//! 字幕校准：解析 ASS、按样式规整文字、统一画布与字号，输出质检问题。
//! 子模块：check（质检）、classify（样式分类）、dialogue / punct / special_chars / tags（文字规整）、
//! encoding（读取并识别编码）、fill（射手网批量下载）、shift（调整时间轴）。
pub mod check;
pub mod classify;
pub mod dialogue;
pub mod encoding;
pub mod fill;
pub mod punct;
pub mod shift;
pub mod special_chars;
pub mod tags;

use self::special_chars::{clean_special, has_garbled, restore_big5_punct, strip_invisible};
use self::punct::{cn_punct, en_marks, en_punct};
use self::dialogue::{regularize_dash, regularize_markers};
use self::classify::{classify, normalize_note, normalize_title, strip_space_before_title_mark, Style};
use self::tags::{is_positioned, mask_tags, remove_font_size, scale_font_size, scale_tag_coords, script_resolution, with_tags_protected, OUTPUT_RES};
use self::check::{check_timeline_cross, check_monolingual, check_song_symbol, has_latin, is_tagged_dialogue, LEGACY_SONG_MARK, SONG_MARK};

// ---- 统一样式参数（PlayRes 1280×720）----
// 字体只用各平台常见的：中文微软雅黑（Windows 自带），英文 Arial（几乎所有系统自带）。
// 本软件播放时只随包带了 Noto Sans SC，找不到这两个字体时由 libass 落到它上面。
/// 中文字体。
pub const ZH_FONT: &str = "Microsoft YaHei";
/// 中文字号。
pub const ZH_SIZE: u32 = 34;
/// 英文字号（写在分隔符里，只作用于英文那一行）。SEPARATOR 是字面量，测试核对两者一致。
#[cfg_attr(not(test), allow(dead_code))]
pub const EN_SIZE: u32 = 24;
/// 英文颜色（ASS 的 &HBBGGRR&）：暖黄色 #FFDC50。同上，由测试核对 SEPARATOR。
#[cfg_attr(not(test), allow(dead_code))]
pub const EN_COLOUR: &str = "&H50DCFF&";
/// 英文那一行实际占的高度（libass 渲染实测，含行距），用来让单行样式和双语中文行顶端对齐。
pub const EN_LINE: u32 = 24;
/// 双语字幕（最下面一行是英文）离底边的距离。
pub const BOTTOM_MARGIN: u32 = 24;

/// 标准中英分隔符：换行 + 英文行样式（Arial、英文字号、黄色）。中文行用所在样式本身的白色。
pub const SEPARATOR: &str = "\\N{\\fnArial\\fs24\\c&H50DCFF&}";

/// 质检/合并过程中发现的可疑行。
#[derive(Debug, Clone, serde::Serialize)]
pub struct Issue {
    pub line: usize,
    pub kind: String,
    pub text: String,
    /// 该条字幕的起止时间（ASS 原样字符串）。
    pub start: String,
    pub end: String,
    /// 对应原文物理行号（1-based，可能多行）。用于编辑器定位。
    pub src_lines: Vec<usize>,
}

/// 一条对白：时间戳区间 + 文本（可能含中英，用 SEPARATOR 分隔）。
#[derive(Debug, Clone)]
pub struct Dialogue {
    pub start: String,
    pub end: String,
    pub text: String,
    /// 这条对白来自原文的物理行号（1-based）。合并后可能含多个。
    pub src_lines: Vec<usize>,
}

/// 时间戳 "H:MM:SS.CS" → 厘秒总数（centiseconds）。非法返回 None。
pub fn parse_time_cs(t: &str) -> Option<u32> {
    let (hms, cs) = t.split_once('.')?;
    let parts: Vec<&str> = hms.split(':').collect();
    if parts.len() != 3 { return None; }
    let h: u32 = parts[0].trim().parse().ok()?;
    let m: u32 = parts[1].parse().ok()?;
    let s: u32 = parts[2].parse().ok()?;
    let c: u32 = cs.parse().ok()?;
    Some(((h * 60 + m) * 60 + s) * 100 + c)
}

impl Dialogue {
    /// 中文段（SEPARATOR 之前，或无 SEPARATOR 时的全部）。
    pub fn zh(&self) -> String {
        match self.text.split_once(SEPARATOR) {
            Some((z, _)) => z.trim().to_string(),
            None => self.text.trim().to_string(),
        }
    }
    /// 英文段（SEPARATOR 之后）；无则 None。
    pub fn en(&self) -> Option<String> {
        self.text.split_once(SEPARATOR).map(|(_, e)| e.trim().to_string())
    }
    /// 由中文段 + 可选英文段重建 text。
    pub fn rebuild(zh: &str, en: Option<&str>) -> String {
        match en {
            Some(e) if !e.is_empty() => format!("{zh}{SEPARATOR}{e}"),
            _ => zh.to_string(),
        }
    }
}

/// 判断一段文本是否含中文。
pub(crate) fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| ('\u{4e00}'..='\u{9fa5}').contains(&c))
}
/// ASS 样式复位标签。字幕组常挂在行尾/行中，校准后统一样式，已无意义，输出前全部删除。
const RESET_TAG: &str = "{\\r}";

/// 去掉 `{...}` 特效/覆盖标签，只留可见文字（用于语言判断，避免字体名里的汉字/字母干扰）。
pub(crate) fn strip_override_tags(text: &str) -> String {
    let mut s = String::with_capacity(text.len());
    let mut skipping = false;
    for c in text.chars() {
        if skipping {
            if c == '}' {
                skipping = false;
            }
            continue;
        }
        if c == '{' {
            skipping = true;
            continue;
        }
        s.push(c);
    }
    s
}

/// 可见文字是否含中文（忽略 `{...}` 标签内容）。
fn visible_has_cjk(text: &str) -> bool {
    has_cjk(&strip_override_tags(text))
}

/// 可见文字是否含拉丁字母（忽略 `{...}` 标签，以及 `\N` `\h` 转义自身的字母）。
fn visible_has_latin(text: &str) -> bool {
    has_latin(&strip_override_tags(text).replace("\\N", "").replace("\\h", ""))
}

/// 把同条内的中英分隔统一为标准 SEPARATOR（拆中英）：
/// 1) 任意 `\N{...}` 旧分隔 → 标准分隔；
/// 2) 裸 `\N`（后面没有 `{...}`）：仅当其前含中文、其后不含中文且含拉丁字母或数字，
///    即「中文\N英文」时才视为中英分隔；英文段只有数字也算（`2003年\N2003.`、`十个\N10.`），
///    否则整行会被当成单语、在双语文件里误报「疑似漏译」。
///    「中文\N中文」这类普通换行保持原样。
fn unify_same_row_sep(text: &str) -> String {
    if let Some(p) = text.find("\\N{") {
        if let Some(q) = text[p..].find('}') {
            let head = &text[..p];
            let tail = &text[p + q + 1..];
            return format!("{}{}{}", head.trim(), SEPARATOR, tail.trim());
        }
    }
    let mut from = 0;
    while let Some(rel) = text[from..].find("\\N") {
        let p = from + rel;
        let (head, tail) = (&text[..p], &text[p + 2..]);
        if visible_has_cjk(head) && !visible_has_cjk(tail) && visible_has_latin_or_digit(tail) {
            return format!("{}{}{}", head.trim(), SEPARATOR, tail.trim());
        }
        from = p + 2;
    }
    text.to_string()
}

/// 把「时间轴完全相同但不相邻」的两条挪到相邻位置（落在先出现的那条处，中文那条在前），
/// 交给后面的相邻合并。针对中文块、英文块分开存放的字幕。
/// 只处理干净情形：整个文件里该时间轴恰好两条、且都还没有译文分隔，并且满足其一：
/// - 一条含中文、另一条只有英文（`is_separated_zh_en`）；
/// - 两条都没有中文（中文块里也是字母数字，如 `G...T...` / `Golf... Tango...`）：
///   按所在的块判断谁属于中文块（`zh_block_side`），分不清就不动。
///
/// 同语言的中文重复、三条及以上同轴的保持原样，避免误并。
fn pair_up_separated(ds: Vec<Dialogue>) -> Vec<Dialogue> {
    use std::collections::HashMap;
    // 先出现的 a → (后出现的 b, 是否 b 放在前面)
    let mut partner: HashMap<usize, (usize, bool)> = HashMap::new();
    let mut moved = vec![false; ds.len()];
    {
        let mut by_time: HashMap<(&str, &str), Vec<usize>> = HashMap::new();
        for (i, d) in ds.iter().enumerate() {
            by_time.entry((d.start.as_str(), d.end.as_str())).or_default().push(i);
        }
        for idx in by_time.values() {
            if let [a, b] = idx[..] {
                if b - a <= 1 {
                    continue;
                }
                let pair = if is_separated_zh_en(&ds[a], &ds[b]) {
                    Some(false) // 中英谁在前由后面的合并按「含中文」决定
                } else if is_separated_non_cjk_pair(&ds[a], &ds[b]) {
                    zh_block_side(&ds, a, b).map(|zh| zh == b)
                } else {
                    None
                };
                if let Some(b_first) = pair {
                    partner.insert(a, (b, b_first));
                    moved[b] = true;
                }
            }
        }
    }
    if partner.is_empty() {
        return ds;
    }
    let mut out = Vec::with_capacity(ds.len());
    for i in 0..ds.len() {
        if moved[i] {
            continue;
        }
        match partner.get(&i) {
            Some(&(j, true)) => {
                out.push(ds[j].clone());
                out.push(ds[i].clone());
            }
            Some(&(j, false)) => {
                out.push(ds[i].clone());
                out.push(ds[j].clone());
            }
            None => out.push(ds[i].clone()),
        }
    }
    out
}

/// 两条都没有中文、都没有译文分隔、都含字母或数字：可能是「中文块里也写成字母数字」的一对。
fn is_separated_non_cjk_pair(a: &Dialogue, b: &Dialogue) -> bool {
    [a, b].iter().all(|d| {
        !d.text.contains(SEPARATOR) && !visible_has_cjk(&d.text) && visible_has_latin_or_digit(&d.text)
    })
}

/// 同轴不相邻的 a、b 两条（都没有中文）里，哪条属于中文块：看各自前后最近的 3 条
/// （不算 a、b 本身）里含中文的比例，比例高的那条在中文块里。一样高（分不清）返回 None。
fn zh_block_side(ds: &[Dialogue], a: usize, b: usize) -> Option<usize> {
    const WINDOW: usize = 3;
    let cjk_share = |i: usize| {
        let lo = i.saturating_sub(WINDOW);
        let hi = (i + WINDOW).min(ds.len() - 1);
        let near: Vec<usize> = (lo..=hi).filter(|&k| k != a && k != b).collect();
        let cjk = near.iter().filter(|&&k| visible_has_cjk(&ds[k].text)).count();
        (cjk, near.len().max(1))
    };
    let ((ca, na), (cb, nb)) = (cjk_share(a), cjk_share(b));
    // 比较 ca/na 与 cb/nb（交叉相乘，避免浮点）
    match (ca * nb).cmp(&(cb * na)) {
        std::cmp::Ordering::Greater => Some(a),
        std::cmp::Ordering::Less => Some(b),
        std::cmp::Ordering::Equal => None,
    }
}

/// 可见文字是否含拉丁字母或数字：英文译文的判据，`1955.` 这类纯数字译文也算。
fn visible_has_latin_or_digit(text: &str) -> bool {
    visible_has_latin(text)
        || strip_override_tags(text).chars().any(|c| c.is_ascii_digit())
}

/// 两条是否构成「分开存放的一中一英」：都没有译文分隔，一条含中文，
/// 另一条不含中文且含拉丁字母或数字（年份等纯数字译文如 `1955.` 也要能配上）。
fn is_separated_zh_en(a: &Dialogue, b: &Dialogue) -> bool {
    if a.text.contains(SEPARATOR) || b.text.contains(SEPARATOR) {
        return false;
    }
    match (visible_has_cjk(&a.text), visible_has_cjk(&b.text)) {
        (true, false) => visible_has_latin_or_digit(&b.text),
        (false, true) => visible_has_latin_or_digit(&a.text),
        _ => false,
    }
}

/// 若干条的原文行号并集，升序去重。
fn union_src_lines(rows: &[&Dialogue]) -> Vec<usize> {
    let mut lines: Vec<usize> = rows.iter().flat_map(|r| r.src_lines.iter().copied()).collect();
    lines.sort_unstable();
    lines.dedup();
    lines
}

/// 同一组（相邻、时间轴完全相同）里该合并的一中一英，返回 (上行, 下行) 的下标。
/// 已带译文的双语行不参与配对，否则它自己的英文会被顶掉。
/// - 有中文行：第一条中文配第一条不含中文的，缺一不配（两条都是中文就不合并）；
/// - 都没有中文：恰好两条才配，第一条在上（配对时已把中文块那条放在前面），更多条分不清，不配。
fn zh_en_pair(group: &[&Dialogue]) -> Option<(usize, usize)> {
    let plain = |k: &usize| !group[*k].text.contains(SEPARATOR);
    let (zh, en): (Vec<usize>, Vec<usize>) = (0..group.len())
        .filter(plain)
        .partition(|&k| visible_has_cjk(&group[k].text));
    match (zh.first(), &en[..]) {
        (Some(&z), [e, ..]) => Some((z, *e)),
        (None, &[a, b]) if group.len() == 2 => Some((a, b)),
        _ => None,
    }
}

/// 合并一组相邻、时间轴完全相同的对白。只有一对一中一英会并成一条（落在两者中先出现的位置），
/// 其余的（注释、画面文字、已是双语的台词……）都原样保留，一条也不丢；正文完全相同的重复行只留一条。
fn merge_group(group: &[&Dialogue]) -> Vec<Dialogue> {
    let pair = zh_en_pair(group);
    let mut out: Vec<Dialogue> = Vec::with_capacity(group.len());
    for (k, row) in group.iter().enumerate() {
        match pair {
            Some((zh, en)) if k == zh.min(en) => out.push(Dialogue {
                text: Dialogue::rebuild(group[zh].text.trim(), Some(&group[en].text)),
                src_lines: union_src_lines(&[group[zh], group[en]]),
                ..(*row).clone()
            }),
            Some((zh, en)) if k == zh.max(en) => {}
            // 正文和已输出的某一条（或其中文段、英文段）完全相同 → 只并入行号
            _ => match out.iter_mut().find(|o| {
                let text = row.text.trim();
                o.text.trim() == text || o.zh() == text || o.en().as_deref() == Some(text)
            }) {
                Some(same) => same.src_lines = union_src_lines(&[&*same, row]),
                None => out.push((*row).clone()),
            },
        }
    }
    out
}

const NEAR_MISS_CS: u32 = 50; // 0.5s

/// 合并中英：先统一同条分隔；再把时间轴完全相同的一中一英合并（中文在前，见 `merge_group`），
/// 相邻的直接合并，不相邻的先配对挪到一起再合并。同轴的其它行原样保留。
/// 相邻两条时间轴差 ≤0.5s 且一中一英但未完全相同 → 提示，不合并。
pub fn merge_bilingual(dialogues: Vec<Dialogue>) -> (Vec<Dialogue>, Vec<Issue>) {
    let mut issues = Vec::new();
    let ds: Vec<Dialogue> = dialogues.into_iter().map(|mut d| {
        d.text = unify_same_row_sep(&d.text);
        d
    }).collect();
    let ds = pair_up_separated(ds);
    let mut out: Vec<Dialogue> = Vec::new();
    let mut i = 0;
    while i < ds.len() {
        let mut group = vec![&ds[i]];
        let mut j = i + 1;
        while j < ds.len() && ds[j].start == ds[i].start && ds[j].end == ds[i].end {
            group.push(&ds[j]); j += 1;
        }
        if group.len() > 2 {
            issues.push(Issue {
                line: out.len() + 1,
                kind: "同时间轴多于2条".into(),
                text: ds[i].text.clone(),
                start: ds[i].start.clone(),
                end: ds[i].end.clone(),
                src_lines: union_src_lines(&group),
            });
        }
        out.extend(merge_group(&group));
        i = j;
    }
    for k in 1..out.len() {
        let (a, b) = (&out[k - 1], &out[k]);
        let complementary = has_cjk(&a.text) != has_cjk(&b.text);
        if complementary {
            if let (Some(as_), Some(ae), Some(bs), Some(be)) =
                (parse_time_cs(&a.start), parse_time_cs(&a.end), parse_time_cs(&b.start), parse_time_cs(&b.end)) {
                let ds_ = as_.abs_diff(bs); let de_ = ae.abs_diff(be);
                if (ds_ != 0 || de_ != 0) && ds_ <= NEAR_MISS_CS && de_ <= NEAR_MISS_CS {
                    issues.push(Issue { line: k + 1, kind: "疑似未合并中英".into(), text: b.text.clone(), start: b.start.clone(), end: b.end.clone(), src_lines: b.src_lines.clone() });
                }
            }
        }
    }
    (out, issues)
}

/// 去除 UTF-8 BOM，统一换行为 \n。
pub fn preprocess(raw: &str) -> String {
    raw.trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n")
}

/// 判断一条 Dialogue 文本是否无实义内容：去掉 {\...} 特效标签、\N 换行、\h 硬空格、
/// 空白后为空 → 视为空文本行（特效/占位行），应跳过。
fn is_blank_dialogue(text: &str) -> bool {
    // 去掉 {...} 标签、\N \h 和所有空白
    let s = strip_override_tags(text)
        .replace("\\N", "")
        .replace("\\h", "")
        .replace(char::is_whitespace, "");
    s.is_empty()
}

/// 从 .ass 文本解析出所有 Dialogue 行（保留时间与文本主体）。
pub fn parse_dialogues(content: &str) -> Vec<Dialogue> {
    let mut out = Vec::new();
    for (idx, line) in preprocess(content).lines().enumerate() {
        if !line.starts_with("Dialogue:") {
            continue;
        }
        let rest = &line["Dialogue:".len()..];
        let parts: Vec<&str> = rest.splitn(10, ',').collect();
        if parts.len() < 10 {
            continue;
        }
        let text = parts[9].to_string();
        if is_blank_dialogue(&text) {
            continue;
        }
        out.push(Dialogue {
            start: parts[1].trim().to_string(),
            end: parts[2].trim().to_string(),
            text,
            src_lines: vec![idx + 1], // 物理行号 1-based
        });
    }
    out
}

/// 生成统一 ASS 头：四种样式 Bilingual（中英双行）/ Unilingual（普通单行）/ Title（书名）/ Note（注释）。
/// MarginV 控制字幕离底边的距离；Unilingual 与 Note 参数相同。
pub fn build_header() -> String {
    let mut s = String::new();
    s.push_str(&format!("[Script Info]\nPlayResX: {}\nPlayResY: {}\n\n", OUTPUT_RES.0, OUTPUT_RES.1));
    s.push_str("[V4+ Styles]\n");
    s.push_str("Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n");
    // 全部底部居中（Alignment 2），黑色描边 2 + 半透明阴影 1。
    // 单行样式的 MarginV 比双语多抬一行英文的高度，于是它们的中文行顶端与双语字幕的中文行顶端齐平。
    let mono_top = BOTTOM_MARGIN + EN_LINE + ZH_SIZE; // 双语中文行顶端离底边的距离
    let style = |name: &str, size: u32, colour: &str, bold: i32| {
        format!("Style: {name},{ZH_FONT},{size},{colour},&H000000FF,&H00000000,&H96000000,{bold},0,0,0,100,100,0,0,1,2,1,2,30,30,{},1\n",
            if name == "Bilingual" { BOTTOM_MARGIN } else { mono_top - size })
    };
    s.push_str(&style("Bilingual", ZH_SIZE, "&H00FFFFFF", 0));
    s.push_str(&style("Unilingual", ZH_SIZE, "&H00FFFFFF", 0));
    // 书名：同字号加粗
    s.push_str(&style("Title", ZH_SIZE, "&H00FFFFFF", -1));
    // 注释（音效、旁白、外语提示）：略小、浅灰，和台词区分开
    s.push_str(&style("Note", ZH_SIZE - 4, "&H00D8D8D8", 0));
    s.push('\n');
    s.push_str("[Events]\n");
    s.push_str("Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n");
    s
}

/// 完整校准 pipeline：返回 (标准化 .ass 文本, 提示列表)。
pub fn format_ass(content: &str, _char_map: &[(String, String)]) -> (String, Vec<Issue>) {
    let mut issues = Vec::new();
    // 先删掉所有 {\r}：既不留在输出里，也不干扰后面的中英拆分与合并。
    // 同时把旧的音乐符 ∮ 一对一换成 ♪（中英两段都换）。
    // 再往前一步先清字符层面的垃圾：删不可见的控制/格式字符（播放器会画成方框），
    // 把 Big5 标点转码遗留的私用区字符还原成标点。清完只剩空白的行按空行丢弃。
    // 输出画布统一为 OUTPUT_RES，标签里的坐标是按原画布写的，一并换算，否则字幕会跑到别处。
    let source_res = script_resolution(content);
    let parsed: Vec<Dialogue> = parse_dialogues(content).into_iter().map(|mut d| {
        d.text = restore_big5_punct(&strip_invisible(&d.text))
            .replace(RESET_TAG, "").replace(LEGACY_SONG_MARK, SONG_MARK.encode_utf8(&mut [0; 4]));
        d.text = scale_tag_coords(&d.text, source_res);
        d
    }).filter(|d| !is_blank_dialogue(&d.text)).collect();
    let (merged, mut merge_issues) = merge_bilingual(parsed);
    issues.append(&mut merge_issues);
    issues.extend(check_timeline_cross(&merged));
    issues.extend(check_monolingual(&merged));
    issues.extend(check_song_symbol(&merged));

    let mut out = build_header();
    for (i, d) in merged.iter().enumerate() {
        // 以下文字规整都不碰标签内容（with_tags_protected）。
        // 中文段：clean_special → cn_punct → regularize_markers → regularize_dash
        // 不含中文、只有英文的单语行按英文标点处理（en_marks，不补句号，括号保持半角）。
        let mut zh = with_tags_protected(&d.zh(), |raw| {
            let mut t = clean_special(raw);
            let english_only = !visible_has_cjk(&t) && visible_has_latin(&t);
            t = if english_only { en_marks(&t) } else { regularize_markers(&cn_punct(&t)) };
            strip_space_before_title_mark(&regularize_dash(&t))
        });
        // 英文段：clean_special → en_punct → regularize_dash（不做括号全角）
        let en = d.en().map(|raw| {
            with_tags_protected(&raw, |raw| regularize_dash(&en_punct(&clean_special(raw))))
        });
        // 字号统一用样式里的：英文段、普通台词去掉残留的 \fs；
        // 特意排了位置的画面文字保留相对大小，按画布比例换算（带 [外语] 等标签的是台词，不算）。
        // 放在文字规整之后，`}l ` → `}I ` 这类看标签边界的规则才不受影响。
        zh = if is_positioned(&zh) && !is_tagged_dialogue(&strip_override_tags(&zh)) {
            scale_font_size(&zh, source_res)
        } else {
            remove_font_size(&zh)
        };
        let en = en.map(|e| remove_font_size(&e));
        // 英文段为空等同于没有译文（rebuild 也按单行输出）
        let has_en = en.as_deref().is_some_and(|e| !e.is_empty());
        let classified = classify(&zh, has_en);
        zh = match classified.style {
            Style::Title => normalize_title(&zh),
            Style::Note => normalize_note(&zh),
            Style::Bilingual | Style::Unilingual => zh,
        };
        let text = Dialogue::rebuild(&zh, en.as_deref());
        out.push_str(&format!(
            "Dialogue: 0,{},{},{},0,0,0,0,,{}\n",
            d.start, d.end, classified.style.name(), text
        ));
        if let Some(doubt) = classified.doubt {
            issues.push(Issue { line: i + 1, kind: doubt.label().into(), text: text.clone(), start: d.start.clone(), end: d.end.clone(), src_lines: d.src_lines.clone() });
        }
        if has_suspicious_punct(&text) {
            issues.push(Issue { line: i + 1, kind: PUNCT_ISSUE_KIND.into(), text: text.clone(), start: d.start.clone(), end: d.end.clone(), src_lines: d.src_lines.clone() });
        }
        if has_abnormal_font(&text) {
            issues.push(Issue { line: i + 1, kind: "异常字体".into(), text: text.clone(), start: d.start.clone(), end: d.end.clone(), src_lines: d.src_lines.clone() });
        }
        if has_garbled(&text) {
            issues.push(Issue { line: i + 1, kind: "疑似乱码".into(), text: text.clone(), start: d.start.clone(), end: d.end.clone(), src_lines: d.src_lines.clone() });
        }
    }
    (out, issues)
}

/// 是否含「异常字体」：除标准中英分隔符 SEPARATOR 自带的 `{\fnArial…}` 外，正文里还残留 `{\fn…` 字体覆盖标签。
fn has_abnormal_font(text: &str) -> bool {
    text.replace(SEPARATOR, "").contains("{\\fn")
}

/// 标点类提示的统一类型名。所有与标点符号有关的检查都归到这一类，一行只报一条；
/// 不再按具体标点细分成「残留可疑标点[,.]」之类的子类型。
/// 以后新增标点相关规则时，优先往 `has_suspicious_punct` 里加，而不是另起一种提示类型。
const PUNCT_ISSUE_KIND: &str = "残留可疑标点";

/// 校准后的文本里是否还有可疑标点。目前包含三条规则：
/// `,.`；连续两个空格；异常的 `.,`（见 `has_abnormal_dot_comma`）。
/// 英文省略号 `...` 先当成一个整体（`…`）再查，`...,`、`,...` 不算 `.,` / `,.`。
/// 标签内容不算正文（如 `\t(0,500,.5,…)` 里的 `,.`）。
fn has_suspicious_punct(text: &str) -> bool {
    let text = &mask_tags(text).replace("...", "…");
    text.contains(",.") || text.contains("  ") || has_abnormal_dot_comma(text)
}

/// `.,` 是否为「异常」（需提示）：英文缩写点后的逗号（如 `D.C.,`、`Jan.,`）属正常，
/// 其点号前必是字母；仅当某处 `.,` 的点号前不是 ASCII 字母（或在行首）时才视为异常。
fn has_abnormal_dot_comma(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    for i in 0..chars.len() {
        if chars[i] == '.' && i + 1 < chars.len() && chars[i + 1] == ',' {
            let prev_is_letter = i > 0 && chars[i - 1].is_ascii_alphabetic();
            if !prev_is_letter {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod build_tests {
    use super::*;
    #[test]
    fn format_produces_header_and_dialogue() {
        let ass = "[Events]\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,你好!\\N{\\fnArial\\fs30}Hi!\n";
        let (out, _) = format_ass(ass, &[]);
        assert!(out.contains("[V4+ Styles]"));
        assert!(out.contains("Style: Bilingual,Microsoft YaHei,"));
        assert!(out.contains("你好！"));
        assert!(out.contains("Dialogue: 0,0:00:01.00,0:00:02.00,"));
        // 旧分隔符换成新的标准分隔符：英文行 Arial、黄色
        assert!(out.contains(&format!("你好！{SEPARATOR}Hi!")), "{out}");
    }

    /// 取样式头里某个样式的字段（按 Format 行的列名）。
    fn style_field(header: &str, style: &str, field: &str) -> String {
        let fmt: Vec<&str> = header.lines().find(|l| l.starts_with("Format: Name"))
            .unwrap()["Format: ".len()..].split(", ").collect();
        let row: Vec<&str> = header.lines().find(|l| l.starts_with(&format!("Style: {style},")))
            .unwrap()["Style: ".len()..].split(',').collect();
        row[fmt.iter().position(|f| *f == field).unwrap()].to_string()
    }

    #[test]
    fn styles_use_common_fonts_and_white_chinese() {
        let h = build_header();
        for s in ["Bilingual", "Unilingual", "Title", "Note"] {
            assert_eq!(style_field(&h, s, "Fontname"), "Microsoft YaHei", "{s}");
            assert_eq!(style_field(&h, s, "Alignment"), "2", "{s}: 底部居中");
        }
        assert_eq!(style_field(&h, "Bilingual", "PrimaryColour"), "&H00FFFFFF");
        assert_eq!(style_field(&h, "Unilingual", "PrimaryColour"), "&H00FFFFFF");
    }

    #[test]
    fn separator_makes_english_arial_yellow() {
        assert!(SEPARATOR.starts_with("\\N{"));
        assert!(SEPARATOR.contains("\\fnArial"));
        assert!(SEPARATOR.contains(&format!("\\fs{EN_SIZE}")));
        assert!(SEPARATOR.contains(&format!("\\c{EN_COLOUR}")));
        // ASS 颜色是 &HBBGGRR&：黄色 = 红、绿高，蓝低
        let hex = EN_COLOUR.trim_start_matches("&H").trim_end_matches('&');
        let (b, g, r) = (u8::from_str_radix(&hex[0..2], 16).unwrap(),
            u8::from_str_radix(&hex[2..4], 16).unwrap(), u8::from_str_radix(&hex[4..6], 16).unwrap());
        assert!(r > 0xE0 && g > 0xC0 && b < 0x80, "不是黄色: {EN_COLOUR}");
    }

    #[test]
    fn single_line_styles_top_align_with_bilingual_chinese() {
        // 底部对齐时，单行样式比双语多抬高一行英文的高度，中文行顶端才和双语的中文行顶端齐平
        let h = build_header();
        let bi: u32 = style_field(&h, "Bilingual", "MarginV").parse().unwrap();
        for s in ["Unilingual", "Title", "Note"] {
            let size: u32 = style_field(&h, s, "Fontsize").parse().unwrap();
            let m: u32 = style_field(&h, s, "MarginV").parse().unwrap();
            // 顶端 = MarginV + 本行高度；双语中文顶端 = 双语 MarginV + 英文行高 + 中文行高
            assert_eq!(m + size, bi + EN_LINE + ZH_SIZE, "{s}");
        }
    }

    #[test]
    fn english_only_line_gets_english_punct() {
        let ass = "[Events]\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,Hello，world！(laughs)\n";
        let (out, _) = format_ass(ass, &[]);
        assert!(out.contains(",,Hello, world!(laughs)\n"), "{out}");
    }

    #[test]
    fn english_side_fullwidth_punct_to_ascii_in_pipeline() {
        let ass = "[Events]\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,好的…\\N{\\fnArial\\fs30}OK…“fine”？\n";
        let (out, issues) = format_ass(ass, &[]);
        assert!(out.contains(&format!("好的…{SEPARATOR}OK...\"fine\"?\n")), "{out}");
        assert!(!issues.iter().any(|i| i.kind == PUNCT_ISSUE_KIND), "{issues:?}");
    }

    #[test]
    fn ascii_ellipsis_next_to_comma_not_suspicious() {
        // 英文省略号改成 ... 后，「...,」「,...」不应被当成异常 .,  / ,.
        assert!(!has_suspicious_punct("Well..., okay"));
        assert!(!has_suspicious_punct("So,... yes"));
        assert!(has_suspicious_punct("So,. yes"));
    }
    #[test]
    fn fullwidth_applies_to_chinese() {
        let ass = "[Events]\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,你好!\n";
        let (out, _) = format_ass(ass, &[]);
        assert!(out.contains("你好！"));
    }
    #[test]
    fn english_side_stays_halfwidth() {
        // 中英同条：中文段应全角化，英文段必须保持半角（逗号不能变，、不能被全角括号污染）
        let ass = "[Events]\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,你好,世界(测试)\\N{\\fnArial\\fs30}Hello,world(test)\n";
        let (out, _) = format_ass(ass, &[]);
        // 中文段：全角逗号 + 全角括号
        assert!(out.contains("你好，世界"), "中文段逗号应全角: {out}");
        assert!(out.contains("（测试）"), "中文段括号应全角: {out}");
        // 英文段：半角逗号(带空格)、半角括号，绝不能出现全角化
        assert!(out.contains("Hello, world"), "英文段逗号应半角: {out}");
        assert!(out.contains("(test)"), "英文段括号应保持半角: {out}");
        assert!(!out.contains("Hello，"), "英文段逗号被误全角化: {out}");
        assert!(!out.contains("（test"), "英文段括号被误全角化: {out}");
    }

    #[test]
    fn monolingual_bare_line_flagged_in_pipeline() {
        // 双语文件（≥5 条带译文对白、时间轴各异避免被合并）里出现裸中文行「中国 北京」
        // → format_ass 应产出「疑似漏译」提示
        let mut ass = String::from("[Events]\n");
        for i in 0..5 {
            ass.push_str(&format!(
                "Dialogue: 0,0:00:{i:02}.00,0:00:{i:02}.50,Default,,0,0,0,,你好\\N{{\\fnArial\\fs30}}Hi\n"));
        }
        ass.push_str("Dialogue: 0,0:00:30.00,0:00:31.00,Default,,0,0,0,,中国 北京\n");
        let (_, issues) = format_ass(&ass, &[]);
        assert!(issues.iter().any(|i| i.kind == "疑似漏译"),
            "应检出裸中文行: {issues:?}");
    }

    #[test]
    fn digit_only_english_not_flagged_in_pipeline() {
        // 双语文件里「2003年\N2003.」「十个\N10.」：英文段只有数字，也是完整的中英双语行，
        // 不应报「疑似漏译」（绝地战警：生死与共 0:38:38 的误报）
        let mut ass = String::from("[Events]\n");
        for i in 0..5 {
            ass.push_str(&format!(
                "Dialogue: 0,0:00:{i:02}.00,0:00:{i:02}.50,Default,,0,0,0,,你好\\N{{\\fnArial\\fs30}}Hi\n"));
        }
        ass.push_str("Dialogue: 0,0:00:30.00,0:00:31.00,Default,,0,0,0,,2003年\\N2003.\n");
        ass.push_str("Dialogue: 0,0:00:40.00,0:00:41.00,Default,,0,0,0,,十个\\N10!\n");
        let (out, issues) = format_ass(&ass, &[]);
        assert!(!issues.iter().any(|i| i.kind.starts_with("疑似漏译")),
            "纯数字英文段不应报漏译: {issues:?}");
        assert!(out.contains(&format!("2003年{SEPARATOR}2003.")), "应拆成中英两段: {out}");
    }

    #[test]
    fn monolingual_wrapped_note_not_flagged_in_pipeline() {
        // 双语文件里被括号包裹的旁白（中国 北京）→ 正常，不产漏译提示
        let mut ass = String::from("[Events]\n");
        for i in 0..5 {
            ass.push_str(&format!(
                "Dialogue: 0,0:00:{i:02}.00,0:00:{i:02}.50,Default,,0,0,0,,你好\\N{{\\fnArial\\fs30}}Hi\n"));
        }
        ass.push_str("Dialogue: 0,0:00:30.00,0:00:31.00,Default,,0,0,0,,（中国 北京）\n");
        let (_, issues) = format_ass(&ass, &[]);
        assert!(!issues.iter().any(|i| i.kind.contains("漏译")),
            "被括号包裹不应报漏译: {issues:?}");
    }

    #[test]
    fn styled_foreign_tag_not_flagged_in_pipeline() {
        // 巨齿鲨：样式块在前、[外语] 在后的行已标记过，不应再报漏译（否则点按钮会重复插入）
        let mut ass = String::from("[Events]\n");
        for i in 0..5 {
            ass.push_str(&format!(
                "Dialogue: 0,0:00:{i:02}.00,0:00:{i:02}.50,Default,,0,0,0,,你好\\N{{\\fnArial\\fs30}}Hi\n"));
        }
        ass.push_str("Dialogue: 0,0:00:30.00,0:00:31.00,Default,,0,0,0,,{\\an2\\pos(192,219.733)\\fs18}[外语] 你在这儿啊\n");
        ass.push_str("Dialogue: 0,0:00:40.00,0:00:41.00,Default,,0,0,0,,{\\an8}- [外语] 甲 - [外语] 乙\n");
        let (_, issues) = format_ass(&ass, &[]);
        assert!(!issues.iter().any(|i| i.kind.contains("漏译")),
            "样式块后已带[外语]不应报漏译: {issues:?}");
    }

    #[test]
    fn pipeline_strips_invisible_and_restores_big5_punct() {
        let ass = "[Events]\n\
Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,- 你好 - 抱歉\\N{\\fnArial\\fs30}- Hi. - \u{202D}Sorry.\u{7F}\n\
Dialogue: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,,问题是\u{E4D1}\n\
Dialogue: 0,0:00:05.00,0:00:06.00,Default,,0,0,0,,\u{200B}\u{202D}\n";
        let (out, issues) = format_ass(ass, &[]);
        assert!(out.contains("- Hi. - Sorry.\n"), "{out}");
        assert!(out.contains(",问题是…\n"), "{out}");
        // 清完只剩空白的行整条丢弃
        assert_eq!(out.matches("Dialogue:").count(), 2, "{out}");
        assert!(!out.chars().any(|c| matches!(c, '\u{202D}' | '\u{7F}' | '\u{200B}' | '\u{E4D1}')), "{out}");
        assert!(!issues.iter().any(|i| i.kind == "疑似乱码"), "{issues:?}");
    }

    #[test]
    fn pipeline_flags_leftover_garbled_text() {
        let ass = "[Events]\n\
Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,瞬间接\u{E769}剂\n\
Dialogue: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,,快堵住入□\n\
Dialogue: 0,0:00:05.00,0:00:06.00,Default,,0,0,0,,一切正常\n";
        let (_, issues) = format_ass(ass, &[]);
        let garbled: Vec<&Issue> = issues.iter().filter(|i| i.kind == "疑似乱码").collect();
        assert_eq!(garbled.len(), 2, "{issues:?}");
        assert_eq!(garbled[0].src_lines, vec![2]);
        assert_eq!(garbled[1].src_lines, vec![3]);
    }
}

#[cfg(test)]
mod time_tests {
    use super::*;
    #[test]
    fn parse_time_to_cs() {
        assert_eq!(parse_time_cs("0:00:42.66"), Some(4266));
        assert_eq!(parse_time_cs("1:02:03.00"), Some(372300));
        assert_eq!(parse_time_cs("bad"), None);
    }
    #[test]
    fn dialogue_zh_en_split() {
        let d = Dialogue { start:"0:00:01.00".into(), end:"0:00:02.00".into(),
            text: format!("中文{}English", SEPARATOR), src_lines: vec![1] };
        assert_eq!(d.zh(), "中文");
        assert_eq!(d.en(), Some("English".to_string()));
        let d2 = Dialogue { start:"".into(), end:"".into(), text:"纯中文".into(), src_lines: vec![1] };
        assert_eq!(d2.en(), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strips_bom_and_crlf() {
        let s = preprocess("\u{feff}a\r\nb\r\n");
        assert_eq!(s, "a\nb\n");
    }
    #[test]
    fn parses_dialogue_lines() {
        let ass = "\u{feff}[Events]\r\nDialogue: 0,0:00:02.20,0:00:05.68,Default,,0,0,0,,中文\\N{\\fnArial\\fs30}English\r\n";
        let ds = parse_dialogues(ass);
        assert_eq!(ds.len(), 1);
        assert_eq!(ds[0].start, "0:00:02.20");
        // 解析阶段原样保留，分隔符的统一在 merge_bilingual 里做
        assert!(ds[0].text.contains("\\N{\\fnArial\\fs30}"));
    }
}

#[cfg(test)]
mod blank_tests {
    use super::*;
    #[test]
    fn blank_dialogue_detection() {
        assert!(is_blank_dialogue(""));
        assert!(is_blank_dialogue("{\\pos(100,200)}"));
        assert!(is_blank_dialogue("{\\shad1}\\N{\\fnArial}"));
        assert!(is_blank_dialogue("   \\N  "));
        assert!(!is_blank_dialogue("你好"));
        assert!(!is_blank_dialogue("{\\b0}Hello"));
        assert!(!is_blank_dialogue("中文\\N{\\fnArial}English"));
    }
    #[test]
    fn parse_skips_blank_dialogues() {
        let ass = "[Events]\n\
Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,你好\n\
Dialogue: 0,0:00:01.50,0:00:02.50,Default,,0,0,0,,{\\pos(1,2)}\n\
Dialogue: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,,世界\n";
        let ds = parse_dialogues(ass);
        assert_eq!(ds.len(), 2); // 空文本行被跳过
        assert_eq!(ds[0].text, "你好");
        assert_eq!(ds[1].text, "世界");
    }
}

#[cfg(test)]
mod src_line_tests {
    use super::*;
    #[test]
    fn parse_records_physical_line_numbers() {
        // 第1行 [Events]、第2行 Dialogue、第3行空文本特效行(跳过)、第4行 Dialogue
        let ass = "[Events]\n\
Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,你好\n\
Dialogue: 0,0:00:01.50,0:00:02.50,Default,,0,0,0,,{\\pos(1,2)}\n\
Dialogue: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,,世界\n";
        let ds = parse_dialogues(ass);
        assert_eq!(ds.len(), 2);
        assert_eq!(ds[0].src_lines, vec![2]); // 「你好」在物理第2行
        assert_eq!(ds[1].src_lines, vec![4]); // 「世界」在物理第4行(第3行被跳过但仍占行号)
    }
}

#[cfg(test)]
mod merge_tests {
    use super::*;
    fn d(s:&str,e:&str,t:&str)->Dialogue{Dialogue{start:s.into(),end:e.into(),text:t.into(),src_lines:vec![1]}}
    #[test]
    fn merge_same_timeline_zh_en() {
        let input = vec![
            d("0:00:01.00","0:00:02.00","你好"),
            d("0:00:01.00","0:00:02.00","Hello"),
        ];
        let (out, issues) = merge_bilingual(input);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].zh(), "你好");
        assert_eq!(out[0].en(), Some("Hello".to_string()));
        assert!(issues.is_empty());
    }
    #[test]
    fn split_same_row_reunifies() {
        let input = vec![ d("0:00:01.00","0:00:02.00","中文\\N{\\fnX}英文") ];
        let (out, _) = merge_bilingual(input);
        assert_eq!(out[0].zh(), "中文");
        assert_eq!(out[0].en(), Some("英文".to_string()));
    }
    #[test]
    fn near_miss_reports_not_merges() {
        let input = vec![
            d("0:00:01.00","0:00:02.00","你好"),
            d("0:00:01.30","0:00:02.20","Hello"),
        ];
        let (out, issues) = merge_bilingual(input);
        assert_eq!(out.len(), 2);
        assert!(issues.iter().any(|i| i.kind == "疑似未合并中英"));
    }
}

#[cfg(test)]
mod separated_tests {
    use super::*;
    fn d(s: &str, e: &str, t: &str, line: usize) -> Dialogue {
        Dialogue { start: s.into(), end: e.into(), text: t.into(), src_lines: vec![line] }
    }

    #[test]
    fn non_adjacent_same_timeline_pair_merged() {
        // 英文块在前、中文块在后（各自成段），时间轴逐条相同 → 两两合并，落在先出现的位置
        let input = vec![
            d("0:00:01.00", "0:00:02.00", "Hello", 1),
            d("0:00:03.00", "0:00:04.00", "Bye", 2),
            d("0:00:01.00", "0:00:02.00", "你好", 3),
            d("0:00:03.00", "0:00:04.00", "再见", 4),
        ];
        let (out, issues) = merge_bilingual(input);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].text, format!("你好{SEPARATOR}Hello"));
        assert_eq!(out[1].text, format!("再见{SEPARATOR}Bye"));
        assert_eq!(out[0].src_lines, vec![1, 3]);
        assert!(issues.is_empty(), "{issues:?}");
    }

    #[test]
    fn non_adjacent_same_language_not_merged() {
        // 同轴但都是中文（或都是英文）→ 不是中英对，原样保留，不丢行
        let input = vec![
            d("0:00:01.00", "0:00:02.00", "你好", 1),
            d("0:00:03.00", "0:00:04.00", "中间", 2),
            d("0:00:01.00", "0:00:02.00", "你好啊", 3),
        ];
        let (out, _) = merge_bilingual(input);
        assert_eq!(out.len(), 3);
        assert_eq!(out[2].text, "你好啊");
    }

    #[test]
    fn non_adjacent_already_bilingual_not_merged() {
        // 其中一条已是双语 → 不再并入别的行
        let input = vec![
            d("0:00:01.00", "0:00:02.00", "你好\\N{\\fnArial\\fs30}Hello", 1),
            d("0:00:03.00", "0:00:04.00", "中间", 2),
            d("0:00:01.00", "0:00:02.00", "Hi there", 3),
        ];
        let (out, _) = merge_bilingual(input);
        assert_eq!(out.len(), 3);
    }

    #[test]
    fn three_rows_on_same_timeline_left_alone() {
        // 同轴三条且不相邻 → 无法确定谁配谁，不挪动
        let input = vec![
            d("0:00:01.00", "0:00:02.00", "你好", 1),
            d("0:00:03.00", "0:00:04.00", "中间", 2),
            d("0:00:01.00", "0:00:02.00", "Hello", 3),
            d("0:00:05.00", "0:00:06.00", "后面", 4),
            d("0:00:01.00", "0:00:02.00", "Hi", 5),
        ];
        let (out, _) = merge_bilingual(input);
        assert_eq!(out.len(), 5);
    }

    #[test]
    fn non_adjacent_digits_only_english_row_paired() {
        // 英文行只有数字和标点（如年份「1955.」）也算英文译文，应与中文配对合并
        let input = vec![
            d("0:26:00.01", "0:26:01.84", "1955年", 1),
            d("0:26:02.00", "0:26:03.00", "中间", 2),
            d("0:26:00.01", "0:26:01.84", "1955.", 3),
        ];
        let (out, _) = merge_bilingual(input);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].text, format!("1955年{SEPARATOR}1955."));
        assert_eq!(out[0].src_lines, vec![1, 3]);
    }

    #[test]
    fn non_adjacent_punct_only_row_not_paired() {
        // 只有标点、没有字母也没有数字的行不当作英文译文，不挪动
        let input = vec![
            d("0:00:01.00", "0:00:02.00", "你好", 1),
            d("0:00:03.00", "0:00:04.00", "中间", 2),
            d("0:00:01.00", "0:00:02.00", "...", 3),
        ];
        let (out, _) = merge_bilingual(input);
        assert_eq!(out.len(), 3);
    }

    #[test]
    fn non_adjacent_pair_without_chinese_uses_block_to_pick_top_line() {
        // 中文块里也是字母数字（G...T...），两侧都没有中文：按所在块判断谁在上。
        // 中文块在前
        let input = vec![
            d("0:00:01.00", "0:00:02.00", "告诉我车牌号", 1),
            d("0:00:03.00", "0:00:04.00", "G...T...", 2),
            d("0:00:05.00", "0:00:06.00", "记好了", 3),
            d("0:00:01.00", "0:00:02.00", "Give me the tag number.", 4),
            d("0:00:03.00", "0:00:04.00", "Golf... Tango...", 5),
            d("0:00:05.00", "0:00:06.00", "Got it.", 6),
        ];
        let (out, _) = merge_bilingual(input);
        assert_eq!(out.len(), 3, "{out:?}");
        assert_eq!(out[1].text, format!("G...T...{SEPARATOR}Golf... Tango..."));
        assert_eq!(out[1].src_lines, vec![2, 5]);
        // 英文块在前：仍然是中文块里的那条在上
        let input = vec![
            d("0:00:01.00", "0:00:02.00", "Give me the tag number.", 1),
            d("0:00:03.00", "0:00:04.00", "AV-81.", 2),
            d("0:00:05.00", "0:00:06.00", "Got it.", 3),
            d("0:00:01.00", "0:00:02.00", "告诉我车牌号", 4),
            d("0:00:03.00", "0:00:04.00", "AV-81", 5),
            d("0:00:05.00", "0:00:06.00", "记好了", 6),
        ];
        let (out, _) = merge_bilingual(input);
        assert_eq!(out.len(), 3, "{out:?}");
        assert_eq!(out[1].text, format!("AV-81{SEPARATOR}AV-81."));
        assert_eq!(out[1].src_lines, vec![2, 5]);
    }

    #[test]
    fn non_adjacent_pair_without_chinese_left_alone_when_blocks_unclear() {
        // 周围都是英文、分不出哪条属于中文块 → 不挪动
        let input = vec![
            d("0:00:01.00", "0:00:02.00", "Hello", 1),
            d("0:00:03.00", "0:00:04.00", "Middle", 2),
            d("0:00:01.00", "0:00:02.00", "Hi", 3),
        ];
        let (out, _) = merge_bilingual(input);
        assert_eq!(out.len(), 3);
    }

    #[test]
    fn adjacent_pair_without_chinese_keeps_both_lines() {
        // 相邻同轴、两条都没有中文：第一条在上、第二条在下，不能丢行也不能重复
        let input = vec![
            d("0:00:01.00", "0:00:02.00", "AV-81", 1),
            d("0:00:01.00", "0:00:02.00", "AV-81 here.", 2),
        ];
        let (out, _) = merge_bilingual(input);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].text, format!("AV-81{SEPARATOR}AV-81 here."));
        assert_eq!(out[0].src_lines, vec![1, 2]);
    }

    /// 输出各条的 (正文, 原文行号)，方便一次核对「哪些行还在、有没有并错」。
    fn rows(out: &[Dialogue]) -> Vec<(&str, Vec<usize>)> {
        out.iter().map(|x| (x.text.as_str(), x.src_lines.clone())).collect()
    }

    #[test]
    fn adjacent_chinese_rows_on_same_timeline_all_kept() {
        // 相邻同轴、两条都是中文（台词 + 注释）：不是中英对，两条都要保留
        let input = vec![
            d("0:00:01.00", "0:00:02.00", "加龄臭万岁", 1),
            d("0:00:01.00", "0:00:02.00", "中老年特有的体臭的俗称", 2),
        ];
        let (out, _) = merge_bilingual(input);
        assert_eq!(rows(&out), vec![("加龄臭万岁", vec![1]), ("中老年特有的体臭的俗称", vec![2])]);
    }

    #[test]
    fn note_before_bilingual_row_keeps_the_dialogue() {
        // 注释在前、双语台词在后（行尸走肉 S03E01 0:15:00）：台词整句不能丢
        let input = vec![
            d("0:15:00.13", "0:15:01.85", "{\\an8}一首凯尔特民谣", 1),
            d("0:15:00.13", "0:15:01.85", "那就唱《离别的酒杯》吧\\N{\\fnArial\\fs30}How about \"Parting Glass\"?", 2),
        ];
        let (out, _) = merge_bilingual(input);
        let bilingual = format!("那就唱《离别的酒杯》吧{SEPARATOR}How about \"Parting Glass\"?");
        assert_eq!(rows(&out), vec![("{\\an8}一首凯尔特民谣", vec![1]), (bilingual.as_str(), vec![2])]);
    }

    #[test]
    fn bilingual_row_before_note_keeps_its_english() {
        // 双语台词在前、注释在后（邪恶力量 S06E03 0:26:07）：台词的英文和注释都不能丢
        let input = vec![
            d("0:26:07.07", "0:26:08.00", "是谁\\N{\\fnArial\\fs30}What is \"Second\"?!", 1),
            d("0:26:07.07", "0:26:08.00", "关于这句话有一段经典的视频", 2),
        ];
        let (out, _) = merge_bilingual(input);
        let bilingual = format!("是谁{SEPARATOR}What is \"Second\"?!");
        assert_eq!(rows(&out), vec![(bilingual.as_str(), vec![1]), ("关于这句话有一段经典的视频", vec![2])]);
    }

    #[test]
    fn adjacent_bilingual_row_does_not_swallow_english_row() {
        // 双语台词旁边还有一条同轴英文：不能拿它顶替原来的译文
        let input = vec![
            d("0:00:01.00", "0:00:02.00", "你好\\N{\\fnArial\\fs30}Hello", 1),
            d("0:00:01.00", "0:00:02.00", "♪ La la la ♪", 2),
        ];
        let (out, _) = merge_bilingual(input);
        let bilingual = format!("你好{SEPARATOR}Hello");
        assert_eq!(rows(&out), vec![(bilingual.as_str(), vec![1]), ("♪ La la la ♪", vec![2])]);
    }

    #[test]
    fn extra_rows_beside_a_zh_en_pair_are_kept() {
        // 同轴三条：第一条中文与第一条英文合并，多出来的原样保留，并提示一次（含全部行号）
        let input = vec![
            d("0:00:01.00", "0:00:02.00", "你好", 1),
            d("0:00:01.00", "0:00:02.00", "(东京)", 2),
            d("0:00:01.00", "0:00:02.00", "Hello", 3),
        ];
        let (out, issues) = merge_bilingual(input);
        let merged = format!("你好{SEPARATOR}Hello");
        assert_eq!(rows(&out), vec![(merged.as_str(), vec![1, 3]), ("(东京)", vec![2])]);
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert_eq!(issues[0].kind, "同时间轴多于2条");
        assert_eq!(issues[0].line, 1);
        assert_eq!(issues[0].src_lines, vec![1, 2, 3]);
    }

    #[test]
    fn three_adjacent_rows_without_chinese_are_not_merged() {
        // 同轴三条都没有中文：分不清谁是谁的译文，全部原样保留
        let input = vec![
            d("0:00:01.00", "0:00:02.00", "One", 1),
            d("0:00:01.00", "0:00:02.00", "Two", 2),
            d("0:00:01.00", "0:00:02.00", "Three", 3),
        ];
        let (out, _) = merge_bilingual(input);
        assert_eq!(rows(&out), vec![("One", vec![1]), ("Two", vec![2]), ("Three", vec![3])]);
    }

    #[test]
    fn identical_chinese_rows_on_same_timeline_collapse_to_one() {
        // 正文完全一样的重复行只留一条，否则画面上会叠两行相同的字
        let input = vec![
            d("0:00:01.00", "0:00:02.00", "你好", 1),
            d("0:00:01.00", "0:00:02.00", "你好", 2),
        ];
        let (out, _) = merge_bilingual(input);
        assert_eq!(rows(&out), vec![("你好", vec![1, 2])]);
    }

    #[test]
    fn duplicate_of_a_merged_row_is_not_shown_again() {
        // 重复的中文已经在合并后的双语行里了，不再单独叠一行
        let input = vec![
            d("0:00:01.00", "0:00:02.00", "你好", 1),
            d("0:00:01.00", "0:00:02.00", "你好", 2),
            d("0:00:01.00", "0:00:02.00", "Hello", 3),
        ];
        let (out, _) = merge_bilingual(input);
        let merged = format!("你好{SEPARATOR}Hello");
        assert_eq!(rows(&out), vec![(merged.as_str(), vec![1, 2, 3])]);
    }

    #[test]
    fn missing_translation_issue_points_only_at_its_own_row() {
        // 同轴的「画面文字 + 双语台词」：提示只能指向画面文字那一行，
        // 否则点「标记为外语」会把旁边的双语台词也标上（大白鲨 0:06:55）
        let mut ass = String::from("[Events]\n");
        for k in 0..6 {
            ass.push_str(&format!("Dialogue: 0,0:00:0{k}.00,0:00:0{k}.50,Default,,0,0,0,,你好\\N{{\\fnArial}}Hi\n"));
        }
        ass.push_str("Dialogue: 0,0:06:55.33,0:06:57.00,Default,,0,0,0,,等我上去\\N{\\fnArial}Wait a minute.\n");
        ass.push_str("Dialogue: 0,0:06:55.33,0:06:57.00,Default,,0,0,0,,艾米提警局\n");
        let (out, issues) = format_ass(&ass, &[]);
        assert!(out.contains(&format!(",Bilingual,0,0,0,0,,等我上去{SEPARATOR}Wait a minute.\n")), "{out}");
        assert!(out.contains(",Unilingual,0,0,0,0,,艾米提警局\n"), "{out}");
        let miss: Vec<_> = issues.iter().filter(|i| i.kind == "疑似漏译").collect();
        assert_eq!(miss.len(), 1, "{issues:?}");
        assert_eq!(miss[0].src_lines, vec![9]);
    }

    #[test]
    fn letters_only_chinese_side_not_flagged_in_pipeline() {
        // 双语文件、中英分块，中文块里的 G...T... 与英文块配对后不再报漏译
        let mut ass = String::from("[Events]\n");
        let zh = ["告诉我车牌号", "G...T...", "5...9...2...N", "记好了", "收到", "AV-81"];
        let en = ["Give me the tag number.", "Golf... Tango...", "five... niner... two... November.", "Got it.", "Copy.", "AV-81."];
        for (k, t) in zh.iter().enumerate() {
            ass.push_str(&format!("Dialogue: 1,0:00:{:02}.00,0:00:{:02}.50,CHS,,0,0,0,,{t}\n", k * 2, k * 2));
        }
        for (k, t) in en.iter().enumerate() {
            ass.push_str(&format!("Dialogue: 0,0:00:{:02}.00,0:00:{:02}.50,ENG,,0,0,0,,{t}\n", k * 2, k * 2));
        }
        let (out, issues) = format_ass(&ass, &[]);
        assert!(!issues.iter().any(|i| i.kind.contains("漏译")), "{issues:?}");
        assert_eq!(out.matches("Dialogue:").count(), 6, "{out}");
        assert!(out.contains(&format!(",Bilingual,0,0,0,0,,G...T...{SEPARATOR}Golf... Tango...\n")), "{out}");
        assert!(out.contains(&format!(",,AV-81{SEPARATOR}AV-81.\n")), "{out}");
    }

    #[test]
    fn font_name_with_chinese_does_not_hide_english_row() {
        // 英文行带中文字体名标签：仍应识别为英文并合并，不能把英文丢掉
        let input = vec![
            d("0:00:01.00", "0:00:02.00", "你好", 1),
            d("0:00:01.00", "0:00:02.00", "{\\fn微软雅黑}Hello", 2),
        ];
        let (out, _) = merge_bilingual(input);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].zh(), "你好");
        assert_eq!(out[0].en(), Some("{\\fn微软雅黑}Hello".to_string()));
    }

    #[test]
    fn bare_line_break_between_zh_and_en_becomes_separator() {
        let input = vec![ d("0:00:01.00", "0:00:02.00", "慢点好吗 迈克\\NHey slow down Mike", 1) ];
        let (out, _) = merge_bilingual(input);
        assert_eq!(out[0].text, format!("慢点好吗 迈克{SEPARATOR}Hey slow down Mike"));
    }

    #[test]
    fn bare_line_break_picks_the_zh_en_boundary() {
        // 中文\N中文\N英文 → 只在中英交界处换成标准分隔
        assert_eq!(
            unify_same_row_sep("第一行\\N第二行\\NEnglish line"),
            format!("第一行\\N第二行{SEPARATOR}English line"));
        // 中文\N英文\N英文 → 第一处就是交界
        assert_eq!(
            unify_same_row_sep("中文\\NEnglish one\\NEnglish two"),
            format!("中文{SEPARATOR}English one\\NEnglish two"));
    }

    #[test]
    fn bare_line_break_within_one_language_untouched() {
        for t in ["第一行\\N第二行", "Line one\\NLine two", "中文\\N又是中文\\N123中文", "中文\\NEnglish\\N又是中文", "中文\\N..."] {
            assert_eq!(unify_same_row_sep(t), t);
        }
    }

    #[test]
    fn bare_line_break_before_digit_only_english_is_separator() {
        // 英文段只有数字（年份、数量、倒数）也是中英交界
        assert_eq!(unify_same_row_sep("2003年\\N2003."), format!("2003年{SEPARATOR}2003."));
        assert_eq!(unify_same_row_sep("一  二\\N1, 2..."), format!("一  二{SEPARATOR}1, 2..."));
        assert_eq!(unify_same_row_sep("中文\\N123\\N456"), format!("中文{SEPARATOR}123\\N456"));
    }
}

#[cfg(test)]
mod cleanup_tests {
    use super::*;

    #[test]
    fn reset_tag_removed_from_output() {
        let ass = "[Events]\n\
Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,爸爸\\N{\\fnArial\\fs30}Baba.{\\r}\n\
Dialogue: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,,精灵语{\\r}\\N{\\fnCronos Pro Subhead\\fs14}I am Arwen.{\\r}\n";
        let (out, issues) = format_ass(ass, &[]);
        assert!(!out.contains("{\\r}"), "{out}");
        assert!(out.contains(&format!("爸爸{SEPARATOR}Baba.")));
        assert!(out.contains(&format!("精灵语{SEPARATOR}I am Arwen.")));
        assert!(!issues.iter().any(|i| i.kind == "异常字体"), "{issues:?}");
    }

    #[test]
    fn legacy_song_mark_replaced_in_both_languages() {
        let ass = "[Events]\n\
Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,∮ 有一天当你想唱歌时 ∮\\N{\\fnArial\\fs30}∮ Someday when you sing ∮\n\
Dialogue: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,,∮ 啦啦啦 ∮\n\
Dialogue: 0,0:00:05.00,0:00:06.00,Default,,0,0,0,,♪ 本来就是八分音符 ♪\n\
Dialogue: 0,0:00:07.00,0:00:08.00,Default,,0,0,0,,♫ 这个要人工改 ♫\n";
        let (out, issues) = format_ass(ass, &[]);
        assert!(!out.contains('∮'), "{out}");
        assert!(out.contains(&format!("♪ 有一天当你想唱歌时 ♪{SEPARATOR}♪ Someday when you sing ♪\n")), "{out}");
        assert!(out.contains(",,♪ 啦啦啦 ♪\n"), "{out}");
        assert!(out.contains(",,♪ 本来就是八分音符 ♪\n"), "{out}");
        // 其它乐符不自动改，只提示这一行
        assert!(out.contains("♫ 这个要人工改 ♫"), "{out}");
        let song: Vec<&Issue> = issues.iter().filter(|i| i.kind == "非标准音乐符").collect();
        assert_eq!(song.len(), 1, "{issues:?}");
        assert_eq!(song[0].start, "0:00:07.00");
    }

    #[test]
    fn separated_blocks_merged_in_pipeline() {
        let ass = "[Events]\n\
Dialogue: 0,0:00:01.00,0:00:02.00,ENG,,0,0,0,,Once upon a time{\\r}\n\
Dialogue: 0,0:00:03.00,0:00:04.00,ENG,,0,0,0,,The end\n\
Dialogue: 0,0:00:01.00,0:00:02.00,CHS,,0,0,0,,从前\n\
Dialogue: 0,0:00:03.00,0:00:04.00,CHS,,0,0,0,,完\n";
        let (out, _) = format_ass(ass, &[]);
        assert_eq!(out.matches("Dialogue:").count(), 2, "{out}");
        assert!(out.contains(&format!("从前{SEPARATOR}Once upon a time.")));
        assert!(out.contains(&format!("完{SEPARATOR}The end.")));
    }

    #[test]
    fn style_types_in_pipeline() {
        let ass = "[Events]\n\
Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,你好\\N{\\fnArial\\fs30}Hi\n\
Dialogue: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,,普通台词\n\
Dialogue: 0,0:00:05.00,0:00:06.00,Default,,0,0,0,,《斯巴达克斯: 血与沙》\n\
Dialogue: 0,0:00:07.00,0:00:08.00,Default,,0,0,0,,（一把钥匙）\n\
Dialogue: 0,0:00:09.00,0:00:10.00,Default,,0,0,0,,是 《奇异恩典》啊\n\
Dialogue: 0,0:00:11.00,0:00:12.00,Default,,0,0,0,,[外语] 早上好\n\
Dialogue: 0,0:00:13.00,0:00:14.00,Default,,0,0,0,,中文\\N{\\fnArial\\fs30}\n\
Dialogue: 0,0:00:15.00,0:00:16.00,Default,,0,0,0,,(半角注释)\n";
        let (out, issues) = format_ass(ass, &[]);
        let styles: Vec<&str> = out.lines().filter(|l| l.starts_with("Dialogue:"))
            .map(|l| l.split(',').nth(3).unwrap()).collect();
        assert_eq!(styles, ["Bilingual", "Unilingual", "Title", "Note", "Unilingual", "Unilingual", "Unilingual", "Note"], "{out}");
        assert!(out.contains(",Title,0,0,0,0,,《斯巴达克斯：血与沙》\n"), "{out}");
        assert!(out.contains(",Note,0,0,0,0,,(一把钥匙)\n"), "{out}");
        assert!(out.contains(",Note,0,0,0,0,,(半角注释)\n"), "{out}");
        assert!(out.contains(",Unilingual,0,0,0,0,,是《奇异恩典》啊\n"), "{out}");
        assert!(out.contains(",Unilingual,0,0,0,0,,中文\n"), "{out}");
        assert!(!out.contains("Default"), "{out}");
        assert!(!issues.iter().any(|i| i.kind.starts_with("样式存疑")), "{issues:?}");
    }

    #[test]
    fn header_declares_four_styles() {
        let header = build_header();
        let style_lines: Vec<&str> = header.lines().filter(|l| l.starts_with("Style: ")).collect();
        let names: Vec<&str> = style_lines.iter()
            .map(|l| l["Style: ".len()..].split(',').next().unwrap()).collect();
        assert_eq!(names, ["Bilingual", "Unilingual", "Title", "Note"]);
        // 四种样式参数各不相同（Note 略小浅灰、Title 加粗、Bilingual 离底边更近）
        let params = |name: &str| style_lines.iter()
            .find(|l| l.starts_with(&format!("Style: {name},")))
            .map(|l| l.split_once(',').unwrap().1.to_string()).unwrap();
        assert_ne!(params("Unilingual"), params("Note"));
        assert_ne!(params("Unilingual"), params("Title"));
        assert_ne!(params("Bilingual"), params("Unilingual"));
    }

    #[test]
    fn style_doubts_reported() {
        let ass = "[Events]\n\
Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,(追踪咒)\\N{\\fnArial\\fs30}Tracking spell.\n\
Dialogue: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,,(枪声)(枪声)\n\
Dialogue: 0,0:00:05.00,0:00:06.00,Default,,0,0,0,,（两天没换的衬衫\n\
Dialogue: 0,0:00:07.00,0:00:08.00,Default,,0,0,0,,普通台词\n";
        let (out, issues) = format_ass(ass, &[]);
        let doubts: Vec<(&str, &str)> = issues.iter()
            .filter(|i| i.kind.starts_with("样式存疑"))
            .map(|i| (i.kind.as_str(), i.start.as_str())).collect();
        assert_eq!(doubts, [
            ("样式存疑(双语)", "0:00:01.00"),
            ("样式存疑(多段)", "0:00:03.00"),
            ("样式存疑(未闭合)", "0:00:05.00"),
        ]);
        // 存疑行不擅自改：双语标题保持 Bilingual，多段/未闭合保持 Unilingual
        assert!(out.contains("0:00:01.00,0:00:02.00,Bilingual,"), "{out}");
        assert!(out.contains("0:00:03.00,0:00:04.00,Unilingual,"), "{out}");
        assert!(out.contains("0:00:05.00,0:00:06.00,Unilingual,"), "{out}");
    }

    #[test]
    fn title_only_bilingual_rows_are_not_reported() {
        // 惊声尖叫4：台词里报出的片名，中文只有书名号，属正常格式，不报「样式存疑(双语)」
        let ass = "[Events]\n\
Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,, 《万圣节前夕》《德州电锯杀人狂》{\\r}\\N{\\fnCronos Pro Subhead\\fs14\\1c&H3CF1F3&}Halloween, Texas Chainsaw,\n\
Dialogue: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,, 《厄夜舞会》{\\r}\\N{\\fnCronos Pro Subhead\\fs14\\1c&H3CF1F3&}Prom Night,\n";
        let (out, issues) = format_ass(ass, &[]);
        assert!(!issues.iter().any(|i| i.kind.starts_with("样式存疑")), "{issues:?}");
        assert!(out.contains(&format!(",Bilingual,0,0,0,0,,《厄夜舞会》{SEPARATOR}Prom Night,\n")), "{out}");
        assert!(out.contains(&format!(",Bilingual,0,0,0,0,,《万圣节前夕》《德州电锯杀人狂》{SEPARATOR}Halloween, Texas Chainsaw,\n")), "{out}");
    }

    #[test]
    fn leftover_font_tag_flagged() {
        let ass = "[Events]\n\
Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,{\\fn微软雅黑}你好\\N{\\fnArial\\fs30}Hello.\n\
Dialogue: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,,再见\\N{\\fnArial\\fs30}Bye.\n\
Dialogue: 0,0:00:05.00,0:00:06.00,Default,,0,0,0,,一\\N{\\fnCronos Pro}One\\N{\\fnKaiTi\\fs20}two.\n";
        let (_, issues) = format_ass(ass, &[]);
        let fonts: Vec<&Issue> = issues.iter().filter(|i| i.kind == "异常字体").collect();
        assert_eq!(fonts.len(), 2, "{issues:?}");
        assert_eq!(fonts[0].start, "0:00:01.00");
        assert_eq!(fonts[1].start, "0:00:05.00");
    }

    #[test]
    fn standard_separator_is_not_abnormal_font() {
        assert!(!has_abnormal_font(&format!("你好{SEPARATOR}Hello.")));
        assert!(!has_abnormal_font("纯中文"));
        assert!(has_abnormal_font("{\\fnKaiTi}你好"));
        assert!(has_abnormal_font(&format!("你好{SEPARATOR}{{\\fnArial\\fs30}}Hello.")));
    }
}

#[cfg(test)]
mod dot_comma_tests {
    use super::*;
    #[test]
    fn abbreviation_dot_comma_not_flagged() {
        // 缩写点+逗号：点号前是字母 → 正常，不报
        assert!(!has_abnormal_dot_comma("Washington D.C., is nice"));
        assert!(!has_abnormal_dot_comma("S.O.S., help"));
        assert!(!has_abnormal_dot_comma("in Jan., you win"));
    }
    #[test]
    fn abnormal_dot_comma_flagged() {
        // 点号前非字母（行首 / 空格 / 数字后省略号误接逗号等）→ 异常，报
        assert!(has_abnormal_dot_comma("word .,broken"));  // 点前是空格
        assert!(has_abnormal_dot_comma(".,leading"));      // 行首
    }

    #[test]
    fn suspicious_punct_covers_all_three_rules() {
        assert!(has_suspicious_punct("Hello,.world"));      // ,.
        assert!(has_suspicious_punct("两个  空格"));         // 连续两个空格
        assert!(has_suspicious_punct("word .,broken"));     // 异常的 .,
        assert!(!has_suspicious_punct("Washington D.C., is nice"));
        assert!(!has_suspicious_punct("正常的一句 话。"));
    }

    #[test]
    fn punct_issue_kind_has_no_suffix_in_pipeline() {
        // 英文段「5.,next」规整后是「5., next」：点号前是数字，属异常 `.,`，会留到最后被检查到。
        // 类型名就是「残留可疑标点」，不带「[.,]」之类的后缀；缩写和正常句子不报。
        let ass = "[Events]\n\
Dialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,第五章\\N{\\fnArial\\fs30}Chapter 5.,next\n\
Dialogue: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,,华盛顿\\N{\\fnArial\\fs30}Washington D.C., is nice\n\
Dialogue: 0,0:00:05.00,0:00:06.00,Default,,0,0,0,,很好\\N{\\fnArial\\fs30}All good.\n";
        let (_, issues) = format_ass(ass, &[]);
        let punct: Vec<(&str, &str)> = issues.iter()
            .filter(|i| i.kind.contains("标点"))
            .map(|i| (i.kind.as_str(), i.start.as_str())).collect();
        assert_eq!(punct, [("残留可疑标点", "0:00:01.00")], "{issues:?}");
    }
}




/// 样式标签 `{...}`：内容不参与任何文字规整；坐标按画布比例换算到输出的 1280×720。
#[cfg(test)]
mod override_tag_tests {
    use super::*;

    /// 1280×720 的原文：坐标无需换算，单看标签内容是否原样保留。
    const SAME_RES: &str = "PlayResX: 1280\nPlayResY: 720\n";

    /// 校准只有一条对白的字幕，返回 (输出正文, 提示)。`info` 是 [Script Info] 的内容。
    fn run(info: &str, text: &str) -> (String, Vec<Issue>) {
        let ass = format!("[Script Info]\n{info}\n[Events]\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,{text}\n");
        let (out, issues) = format_ass(&ass, &[]);
        let row = out.lines().find(|l| l.starts_with("Dialogue:")).expect("应有一条输出");
        (row.splitn(10, ',').nth(9).unwrap().to_string(), issues)
    }

    #[test]
    fn chinese_row_tags_stay_half_width() {
        // 行尸走肉 S08E01：标签原样，正文照常换全角标点
        let (text, _) = run(SAME_RES, "{\\fad(700,700)\\an8\\t(0,500,\\blur0)}注:你好,世界(东京)");
        assert_eq!(text, "{\\fad(700,700)\\an8\\t(0,500,\\blur0)}注：你好，世界（东京）");
    }

    #[test]
    fn chinese_half_of_bilingual_row_keeps_tags() {
        let (text, _) = run(SAME_RES, "{\\fad(1,2)}你好,\\N{\\fnArial}Hello.");
        assert_eq!(text, format!("{{\\fad(1,2)}}你好，{SEPARATOR}Hello."));
    }

    #[test]
    fn english_text_tags_get_no_extra_space() {
        // 以前「逗号后补空格」也改了标签：\t(0,500,\blur0) → \t(0,500, \blur0)
        let (text, _) = run(SAME_RES, "{\\t(0,500,\\blur0)}Hello,world");
        assert_eq!(text, "{\\t(0,500,\\blur0)}Hello, world");
    }

    #[test]
    fn tag_content_is_not_ocr_fixed_or_reported_as_bad_punctuation() {
        // 字体名里的 -- 和双空格、\t 的加速度 .5 都不是正文，不该改，也不该报标点提示
        let tag = "{\\fnA--B  C\\t(0,500,.5,\\blur0)}";
        let (text, issues) = run(SAME_RES, &format!("{tag}你好"));
        assert_eq!(text, format!("{tag}你好"));
        assert!(!issues.iter().any(|i| i.kind == PUNCT_ISSUE_KIND), "{issues:?}");
    }

    #[test]
    fn rules_spanning_a_tag_still_work() {
        // 引号跨标签配对、标签后的 l → I（OCR 纠错）都要照旧
        assert_eq!(run(SAME_RES, "\"{\\i1}你好{\\i0}\"").0, "「{\\i1}你好{\\i0}」");
        assert_eq!(run(SAME_RES, "{\\i1}l am here").0, "{\\i1}I am here");
    }

    #[test]
    fn position_is_scaled_from_default_384x288() {
        // 没写画布尺寸、或写成 0，播放器都按 384×288：终结者6 的 (192,242) 是底部居中
        for info in ["", "PlayResX: 0\nPlayResY: 0\n", "PlayResX: 384\nPlayResY: 288\n"] {
            assert_eq!(run(info, "{\\pos(192,242)}你好").0, "{\\pos(640,605)}你好", "{info:?}");
        }
    }

    #[test]
    fn position_is_scaled_from_declared_resolution() {
        assert_eq!(run("PlayResX: 1920\nPlayResY: 1080\n", "{\\pos(960,540)}你好").0, "{\\pos(640,360)}你好");
        assert_eq!(run(SAME_RES, "{\\pos(192.5,242)}你好").0, "{\\pos(192.5,242)}你好");
    }

    #[test]
    fn missing_dimension_is_derived_like_libass() {
        // 只写一边时按 4:3 推另一边；1280 配 1024 是特例
        assert_eq!(run("PlayResY: 720\n", "{\\pos(480,360)}你好").0, "{\\pos(640,360)}你好");
        assert_eq!(run("PlayResX: 640\n", "{\\pos(320,240)}你好").0, "{\\pos(640,360)}你好");
        assert_eq!(run("PlayResX: 1280\n", "{\\pos(640,512)}你好").0, "{\\pos(640,360)}你好");
        assert_eq!(run("PlayResY: 1024\n", "{\\pos(640,512)}你好").0, "{\\pos(640,360)}你好");
    }

    #[test]
    fn move_scales_coordinates_but_not_times() {
        assert_eq!(
            run("", "{\\move(192,144,384,288,0,500)\\org(96,72)\\fad(300,300)}你好").0,
            "{\\move(640,360,1280,720,0,500)\\org(320,180)\\fad(300,300)}你好"
        );
        assert_eq!(run("", "{\\move(-192,144,0,0)}你好").0, "{\\move(-640,360,0,0)}你好");
    }

    #[test]
    fn rectangular_clip_is_scaled_even_inside_t() {
        assert_eq!(
            run("", "{\\clip(0,0,192,144)\\t(0,500,\\iclip(0,0,384,288))}你好").0,
            "{\\clip(0,0,640,360)\\t(0,500,\\iclip(0,0,1280,720))}你好"
        );
    }

    #[test]
    fn malformed_or_vector_coordinates_are_left_alone() {
        for tag in ["{\\pos(192)}", "{\\pos(a,b)}", "{\\pos(192,242}", "{\\clip(m 0 0 l 10 10)}", "{\\pos（192，242）}"] {
            assert_eq!(run("", &format!("{tag}你好")).0, format!("{tag}你好"));
        }
    }

    #[test]
    fn position_text_outside_tags_is_not_scaled() {
        assert_eq!(run("", "代码\\pos(192,242)").0, "代码\\pos（192，242）");
    }

    #[test]
    fn english_half_drops_leftover_font_size() {
        // 冰雪奇缘等：分隔符后面还跟着 {\fs14}，把统一的 24 号英文压成了 14 号
        let (text, _) = run(SAME_RES, "你好\\N{\\fnX}{\\b0}{\\fs14}{\\shad1}Hello.");
        assert_eq!(text, format!("你好{SEPARATOR}{{\\b0}}{{\\shad1}}Hello."));
        let (text, _) = run(SAME_RES, "你好\\N{\\fnX}{\\fs14\\i1}Hello, {\\fs+2}you.");
        assert_eq!(text, format!("你好{SEPARATOR}{{\\i1}}Hello, you."));
    }

    #[test]
    fn ordinary_text_drops_font_size() {
        assert_eq!(run("", "{\\fs28}这座岛").0, "这座岛");
        // 只有 \an8 的注释不算特意排版
        assert_eq!(run("", "{\\an8\\fs18\\b1}爱琴海中的岛民").0, "{\\an8\\b1}爱琴海中的岛民");
        // 行内小字连同恢复默认的 {\fs} 一起去掉
        assert_eq!(run("", "地区{\\fs14}[英国南部]{\\fs}").0, "地区[英国南部]");
    }

    #[test]
    fn positioned_dialogue_with_bracket_tag_uses_default_size() {
        // 终结者6 / 巨齿鲨：外语台词带 \pos，但它是台词，不是画面文字；位置保留
        assert_eq!(run("", "{\\fs14\\pos(192,242)}[外语] 天呐").0, "{\\pos(640,605)}[外语] 天呐");
        assert_eq!(
            run("", "{\\fs14\\pos(192,242)}- [外语] 甲 - [外语] 乙").0,
            "{\\pos(640,605)}- [外语] 甲 - [外语] 乙"
        );
    }

    #[test]
    fn positioned_screen_text_scales_font_size() {
        assert_eq!(run("", "{\\fs18\\pos(192,144)}工牌").0, "{\\fs45\\pos(640,360)}工牌");
        assert_eq!(
            run("", "{\\fs4\\move(0,0,192,144)\\t(0,1500,\\fs36)}哥谭").0,
            "{\\fs10\\move(0,0,640,360)\\t(0,1500,\\fs90)}哥谭"
        );
        // 大画布要缩小，字号看高度比例
        assert_eq!(
            run("PlayResX: 1920\nPlayResY: 1080\n", "{\\fs90\\pos(960,540)}白令海").0,
            "{\\fs60\\pos(640,360)}白令海"
        );
    }

    #[test]
    fn positioned_screen_text_keeps_relative_and_reset_sizes() {
        // \fs+2（相对）和 \fs（恢复默认）与画布无关，不换算
        assert_eq!(
            run("", "{\\pos(192,144)\\fs+2}甲{\\fs-1}乙{\\fs}丙").0,
            "{\\pos(640,360)\\fs+2}甲{\\fs-1}乙{\\fs}丙"
        );
    }

    #[test]
    fn scale_and_spacing_tags_are_not_mistaken_for_font_size() {
        assert_eq!(run("", "{\\fscx130\\fscy90\\fsp2\\fs18}你好").0, "{\\fscx130\\fscy90\\fsp2}你好");
        assert_eq!(
            run("", "{\\pos(192,144)\\fscx130\\fsp2\\fs18}工牌").0,
            "{\\pos(640,360)\\fscx130\\fsp2\\fs45}工牌"
        );
    }

    #[test]
    fn dropping_a_size_tag_leaves_the_visible_text_intact() {
        // 去标签在文字规整之后：标签后的 l → I 照常纠正；两侧空格不会并成双空格而误报标点
        assert_eq!(run(SAME_RES, "{\\fs14}l am here").0, "I am here");
        let (text, issues) = run(SAME_RES, "{\\fs14} 你 {\\fs20} 好");
        assert_eq!(text, "你 好");
        assert!(!issues.iter().any(|i| i.kind == PUNCT_ISSUE_KIND), "{issues:?}");
    }

    #[test]
    fn font_size_text_outside_tags_is_kept() {
        assert_eq!(run("", "代码\\fs14写法").0, "代码\\fs14写法");
    }

    #[test]
    fn calibrating_the_output_again_does_not_resize_screen_text() {
        let ass = "[Events]\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,{\\fs18\\pos(192,144)}工牌\n";
        let (once, _) = format_ass(ass, &[]);
        assert!(once.contains("{\\fs45\\pos(640,360)}工牌\n"), "{once}");
        assert_eq!(format_ass(&once, &[]).0, once);
    }

    #[test]
    fn calibrating_the_output_again_does_not_move_it() {
        let ass = "[Events]\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,{\\pos(192,242)}你好\n";
        let (once, _) = format_ass(ass, &[]);
        let (twice, _) = format_ass(&once, &[]);
        assert!(once.contains("{\\pos(640,605)}你好\n"), "{once}");
        assert_eq!(once, twice);
    }
}
