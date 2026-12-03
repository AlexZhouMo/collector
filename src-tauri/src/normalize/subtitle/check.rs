use crate::normalize::subtitle::{has_cjk, parse_time_cs, strip_override_tags, Dialogue};
pub use crate::normalize::subtitle::Issue;

/// 时间轴交叉：按 start 排序后，每条与其后 3 条比较区间是否重叠（as<be && bs<ae）。
pub fn check_timeline_cross(dialogues: &[Dialogue]) -> Vec<Issue> {
    let mut idx: Vec<usize> = (0..dialogues.len()).collect();
    idx.sort_by_key(|&i| parse_time_cs(&dialogues[i].start).unwrap_or(0));
    let mut issues = Vec::new();
    for a in 0..idx.len() {
        let (as_, ae) = match (parse_time_cs(&dialogues[idx[a]].start), parse_time_cs(&dialogues[idx[a]].end)) {
            (Some(s), Some(e)) => (s, e),
            _ => continue,
        };
        for b in (a + 1)..(a + 4).min(idx.len()) {
            let (bs, be) = match (parse_time_cs(&dialogues[idx[b]].start), parse_time_cs(&dialogues[idx[b]].end)) {
                (Some(s), Some(e)) => (s, e),
                _ => continue,
            };
            // 排除时间轴完全相同的记录：那是正常的中英对（未合并的双语行），不算交叉
            let identical = as_ == bs && ae == be;
            if !identical && as_ < be && bs < ae {
                issues.push(Issue {
                    line: idx[b] + 1,
                    kind: "时间轴交叉".into(),
                    text: dialogues[idx[b]].text.clone(),
                    start: dialogues[idx[b]].start.clone(),
                    end: dialogues[idx[b]].end.clone(),
                    src_lines: dialogues[idx[b]].src_lines.clone(),
                });
            }
        }
    }
    issues
}

/// 是否含拉丁字母（英文判据）。
pub(crate) fn has_latin(s: &str) -> bool {
    s.chars().any(|c| c.is_ascii_alphabetic())
}

/// 整行（trim 后）是否被一对注释标记从头到尾包裹：（…）《…》[…]［…］#…#。
/// 用于识别「标题/旁白/外语/歌词」等正常的单语行，不算漏译。
fn is_fully_wrapped(s: &str) -> bool {
    let t = s.trim();
    let chars: Vec<char> = t.chars().collect();
    if chars.len() < 2 { return false; }
    let (first, last) = (chars[0], chars[chars.len() - 1]);
    matches!((first, last),
        ('（', '）') | ('(', ')') | ('《', '》') |
        ('[', ']') | ('［', '］') | ('#', '#'))
}

/// 行首（trim 后）是否以方括号标签开头、后面还有内容：`[日语] 你好`、`【外语】 早上好`。
/// 用于识别「给外语/咒语/旁白配的中文台词」——形式上是单语但语义合法，不算漏译。
/// 支持半角 [] / 全角 ［］ / 中文实心【】三种方括号；圆括号/书名号不算标签（那些多是普通引用）。
fn has_leading_bracket_tag(s: &str) -> bool {
    let t = s.trim_start();
    let mut chars = t.chars();
    let (open, close) = match chars.next() {
        Some('[') => ('[', ']'),
        Some('［') => ('［', '］'),
        Some('【') => ('【', '】'),
        _ => return false,
    };
    // 找配对 close（同类嵌套按栈计数，跨过就算配对成功）
    let mut depth = 1usize;
    let mut after_close = String::new();
    let mut closed = false;
    for c in chars {
        if closed {
            after_close.push(c);
            continue;
        }
        if c == open { depth += 1; }
        else if c == close {
            depth -= 1;
            if depth == 0 { closed = true; }
        }
    }
    // 必须配对成功、且闭合括号之后还有非空内容（否则属于整行包裹，由 is_fully_wrapped 处理）
    closed && !after_close.trim().is_empty()
}

/// 多人对话形式、每段都以方括号标签开头：`- [外语] 你好 - [外语] 再见`。
/// 按「行首或空白后的 -」切段，要求至少两段且每段都满足 has_leading_bracket_tag。
fn is_dash_tagged_dialogue(s: &str) -> bool {
    let t = s.trim_start();
    if !t.starts_with('-') { return false; }
    let chars: Vec<char> = t.chars().collect();
    let mut segs: Vec<String> = Vec::new();
    let mut cur = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if c == '-' && (i == 0 || chars[i - 1].is_whitespace()) {
            segs.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    segs.push(cur);
    let segs: Vec<&String> = segs.iter().filter(|x| !x.trim().is_empty()).collect();
    !segs.is_empty() && segs.iter().all(|x| has_leading_bracket_tag(x))
}

/// 双语文件判定阈值：带英文译文的对白占比需 ≥ 此值，且绝对条数 ≥ MIN_BILINGUAL_ROWS，
/// 才认定为双语文件。避免纯中文片里偶发的一两句背景英文歌词（碰巧与中文台词时间轴
/// 相同被 merge_bilingual 合并出英文段）把整个文件误判为双语。
const BILINGUAL_RATIO: f64 = 0.30;
const MIN_BILINGUAL_ROWS: usize = 5;

/// 单语行检测（疑似漏加注释标记）：仅当文件整体为双语时生效。
/// 双语判定：带英文译文段的对白占比 ≥ 30% 且不少于 5 条（纯中文片偶发英文歌词不触发）。
/// 逐条：无译文（en() 为 None）且整行未被注释标记包裹的裸单语行 → 提示。
/// 含中文报「疑似漏译」；不含中文但含拉丁字母报「疑似漏译(仅英文)」；
/// 二者皆无（纯标点/数字）不报。
pub fn check_monolingual(dialogues: &[Dialogue]) -> Vec<Issue> {
    // 双语文件判定：带英文译文段（含拉丁字母）的对白占比与绝对条数均达阈值。
    let bilingual_rows = dialogues.iter().filter(|d|
        d.en().map(|e| has_latin(&e)).unwrap_or(false)).count();
    let total = dialogues.len();
    let is_bilingual_file = bilingual_rows >= MIN_BILINGUAL_ROWS
        && total > 0
        && (bilingual_rows as f64 / total as f64) >= BILINGUAL_RATIO;
    if !is_bilingual_file { return Vec::new(); }

    let mut issues = Vec::new();
    for (i, d) in dialogues.iter().enumerate() {
        if d.en().is_some() { continue; }          // 有译文 → 双语行，跳过
        // 判断标记前先去掉 {...} 样式块：`{\an8\pos(…)}[外语] 你好` 也是已标记的行
        let zh = strip_override_tags(&d.zh());
        if is_fully_wrapped(&zh) { continue; }      // 被注释标记包裹 → 正常
        if is_tagged_dialogue(&zh) { continue; }    // [外语] … / - [外语] … - [外语] … → 正常
        let kind = if has_cjk(&zh) {
            "疑似漏译"
        } else if has_latin(&zh) {
            "疑似漏译(仅英文)"
        } else {
            continue;                                // 纯标点/数字 → 不报
        };
        issues.push(Issue { line: i + 1, kind: kind.into(), text: d.text.clone(), start: d.start.clone(), end: d.end.clone(), src_lines: d.src_lines.clone() });
    }
    issues
}

/// 可见文字是否为带方括号标签的台词：`[外语] 你好`、`- [外语] 甲 - [外语] 乙`。
pub(crate) fn is_tagged_dialogue(visible: &str) -> bool {
    has_leading_bracket_tag(visible) || is_dash_tagged_dialogue(visible)
}

/// 规范的音乐符：歌曲字幕统一以 ♪ 标记（2026-11-19 起，此前为 ∮）。
pub const SONG_MARK: char = '♪';
/// 旧的规范音乐符。校准管线会先把它一对一换成 SONG_MARK（见 subtitle::format_ass）。
pub const LEGACY_SONG_MARK: char = '∮';

/// 非标准音乐符：♫♬♩ 等乐符常贴句首/句中、不成对，不宜自动替换，检测出来提示，
/// 人工统一改为 ♪。∮ 也在其列——管线里它已被自动换掉，这里只为单独调用时结论一致。
const NONSTD_SONG_SYMBOLS: &[char] = &[LEGACY_SONG_MARK, '♫', '♬', '♩', '♭', '♮', '♯'];

/// 检测含非标准音乐符（♫♬♩ 等）的行，提示人工统一为 ♪。
/// 只要文本含任一非标准乐符即提示（即便同时也有 ♪，如「♪ 歌词♬ ♪」，那个 ♬ 也该清理）。
pub fn check_song_symbol(dialogues: &[Dialogue]) -> Vec<Issue> {
    let mut issues = Vec::new();
    for (i, d) in dialogues.iter().enumerate() {
        if d.text.chars().any(|c| NONSTD_SONG_SYMBOLS.contains(&c)) {
            issues.push(Issue {
                line: i + 1,
                kind: "非标准音乐符".into(),
                text: d.text.clone(),
                start: d.start.clone(),
                end: d.end.clone(),
                src_lines: d.src_lines.clone(),
            });
        }
    }
    issues
}

#[cfg(test)]
mod cross_tests {
    use super::*;
    use crate::normalize::subtitle::Dialogue;
    fn d(s:&str,e:&str)->Dialogue{Dialogue{start:s.into(),end:e.into(),text:"x".into(),src_lines:vec![1]}}
    #[test]
    fn detects_overlap_within_window() {
        let ds = vec![
            d("0:00:01.00","0:00:05.00"),
            d("0:00:04.00","0:00:06.00"),
        ];
        let issues = check_timeline_cross(&ds);
        assert!(issues.iter().any(|i| i.kind == "时间轴交叉"));
    }
    #[test]
    fn no_overlap_ok() {
        let ds = vec![ d("0:00:01.00","0:00:02.00"), d("0:00:03.00","0:00:04.00") ];
        assert!(check_timeline_cross(&ds).is_empty());
    }
    #[test]
    fn identical_timeline_not_crossing() {
        // 完全相同 start+end 的一中一英 = 正常中英对，不应报交叉
        let ds = vec![
            d("0:00:01.00","0:00:05.00"), // 中
            d("0:00:01.00","0:00:05.00"), // 英，时间完全一样
        ];
        assert!(check_timeline_cross(&ds).is_empty());
    }

    #[test]
    fn cross_issue_carries_src_lines() {
        let mut a = d("0:00:01.00","0:00:05.00"); a.src_lines = vec![10];
        let mut b = d("0:00:04.00","0:00:06.00"); b.src_lines = vec![11];
        let issues = check_timeline_cross(&[a, b]);
        let cross = issues.iter().find(|i| i.kind == "时间轴交叉").unwrap();
        assert_eq!(cross.src_lines, vec![11]); // 报后一条 b 的原文行
    }
}

#[cfg(test)]
mod mono_tests {
    use super::*;
    use crate::normalize::subtitle::{Dialogue, SEPARATOR};

    fn bi(zh: &str, en: &str) -> Dialogue {
        Dialogue { start: "0:00:01.00".into(), end: "0:00:02.00".into(),
            text: format!("{zh}{SEPARATOR}{en}"), src_lines: vec![1] }
    }
    fn mono(t: &str) -> Dialogue {
        Dialogue { start: "0:00:01.00".into(), end: "0:00:02.00".into(), text: t.into(), src_lines: vec![1] }
    }
    /// 生成 n 条双语行，用于让用例满足双语文件阈值（占比 ≥30% 且 ≥5 条）。
    fn bi_rows(n: usize) -> Vec<Dialogue> {
        (0..n).map(|_| bi("你好", "Hi")).collect()
    }

    #[test]
    fn bare_chinese_line_in_bilingual_file_flagged() {
        // 5 条双语 + 1 条裸中文行 → 双语文件，报「疑似漏译」
        let mut ds = bi_rows(5);
        ds.push(mono("中国 北京"));
        let issues = check_monolingual(&ds);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].kind, "疑似漏译");
        assert_eq!(issues[0].text, "中国 北京");
        assert_eq!(issues[0].line, 6);
    }

    #[test]
    fn bare_english_line_in_bilingual_file_flagged() {
        let mut ds = bi_rows(5);
        ds.push(mono("Beijing China"));
        let issues = check_monolingual(&ds);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].kind, "疑似漏译(仅英文)");
    }

    #[test]
    fn wrapped_notes_not_flagged() {
        let mut ds = bi_rows(5);
        ds.extend([
            mono("（中国 北京）"),
            mono("《复仇者联盟》"),
            mono("[咒语]"),
            mono("［咒语］"),
            mono("#歌词#"),
        ]);
        assert!(check_monolingual(&ds).is_empty());
    }

    #[test]
    fn leading_lang_tag_not_flagged() {
        // 双语文件里，行首以 [日语]/[外语]/[咒语] 等方括号标签开头、后跟汉语
        // → 属于合法的注释性单语行，不应报漏译
        let mut ds = bi_rows(5);
        ds.extend([
            mono("[日语] 你好世界"),
            mono("[外语] 早上好"),
            mono("[咒语] 阿瓦达索命"),
            mono("［日语］ 中文注释"),
            mono("【外语】 全角括号"),
        ]);
        assert!(check_monolingual(&ds).is_empty(),
            "行首方括号标签不应报漏译");
    }

    #[test]
    fn dash_tagged_dialogue_not_flagged() {
        // - [外语] XXX - [外语] XXX 形式的多人对话 → 不报漏译
        let mut ds = bi_rows(5);
        ds.extend([
            mono("- [外语] 你好 - [外语] 再见"),
            mono("-[外语] 走吧  -[日语] 好的"),
        ]);
        assert!(check_monolingual(&ds).is_empty());
    }

    #[test]
    fn dash_dialogue_with_untagged_segment_flagged() {
        // 只有一段带标签 → 仍报漏译
        let mut ds = bi_rows(5);
        ds.push(mono("- [外语] 你好 - 再见"));
        assert_eq!(check_monolingual(&ds).len(), 1);
    }

    #[test]
    fn tag_in_middle_still_flagged() {
        // 标签不在行首 → 仍是裸中文，报漏译
        let mut ds = bi_rows(5);
        ds.push(mono("你好 [日语] 世界"));
        assert_eq!(check_monolingual(&ds).len(), 1);
    }

    #[test]
    fn partial_wrap_still_flagged() {
        let mut ds = bi_rows(5);
        ds.push(mono("中国（北京）人"));
        let issues = check_monolingual(&ds);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].kind, "疑似漏译");
    }

    #[test]
    fn pure_chinese_file_skipped() {
        let ds = vec![ mono("你好"), mono("中国 北京"), mono("再见") ];
        assert!(check_monolingual(&ds).is_empty());
    }

    #[test]
    fn bilingual_rows_not_flagged() {
        let mut ds = bi_rows(4);
        ds.push(bi("- 叫车 - 我不叫", "- Get a cab. - I never get cabs."));
        assert!(check_monolingual(&ds).is_empty());
    }

    #[test]
    fn punct_only_line_not_flagged() {
        let mut ds = bi_rows(5);
        ds.extend([ mono("...123..."), mono("♪♪♪") ]);
        assert!(check_monolingual(&ds).is_empty());
    }

    #[test]
    fn occasional_english_lyric_not_treated_as_bilingual() {
        // 回归：《萤火虫之墓》场景——大量纯中文 + 极少数偶发英文歌词行（占比远低于阈值），
        // 不应判为双语文件，因而裸中文行不报漏译。
        let mut ds: Vec<Dialogue> = (0..50).map(|_| mono("纯中文台词")).collect();
        ds.push(bi("就是啊", "MID PLEASURES AND PALACES")); // 时间轴巧合被合并出的伪双语
        ds.push(mono("中国 北京")); // 裸中文行——纯中文片里属正常，不该报
        assert!(check_monolingual(&ds).is_empty(),
            "偶发英文歌词不应把纯中文片判为双语");
    }

    #[test]
    fn below_min_rows_not_bilingual() {
        // 占比达标但绝对条数不足 5 → 不判双语（极短片段防误判）
        let ds = vec![ bi("你好", "Hi"), bi("再见", "Bye"), mono("中国 北京") ];
        assert!(check_monolingual(&ds).is_empty());
    }
}

#[cfg(test)]
mod song_tests {
    use super::*;
    use crate::normalize::subtitle::Dialogue;
    fn line(t: &str) -> Dialogue {
        Dialogue { start: "0:00:01.00".into(), end: "0:00:02.00".into(), text: t.into(), src_lines: vec![1] }
    }

    #[test]
    fn standard_eighth_note_not_flagged() {
        // ♪ 是规范音乐符：成对包裹、贴句首、句中都不提示
        let ds = vec![
            line("♪ 有一天当你想唱歌时 ♪"),
            line("-所以我  -♪耶  今天是我的生日"),
            line("普通台词"),
        ];
        assert!(check_song_symbol(&ds).is_empty());
    }

    #[test]
    fn other_music_notes_flagged() {
        let ds = vec![ line("♪ 我爱上了一个谎言♬ ♪"), line("♫ 啦啦啦 ♫"), line("♩ 啦") ];
        let issues = check_song_symbol(&ds);
        // 含 ♪ 但也含 ♬ 的行同样提示；♫、♩ 行也提示
        assert_eq!(issues.len(), 3);
        assert!(issues.iter().all(|i| i.kind == "非标准音乐符"));
        assert_eq!(issues[0].line, 1);
    }

    #[test]
    fn legacy_integral_symbol_flagged() {
        // 旧的 ∮ 不再是规范符号（管线里会先被自动换成 ♪，单独调用检查时按非标准报）
        let ds = vec![ line("∮ 有一天当你想唱歌时 ∮") ];
        assert_eq!(check_song_symbol(&ds).len(), 1);
    }

    #[test]
    fn song_mark_code_points() {
        // 防止源码被错误编码保存后符号悄悄变样
        assert_eq!(SONG_MARK as u32, 0x266A);
        assert_eq!(LEGACY_SONG_MARK as u32, 0x222E);
    }

    #[test]
    fn plain_line_not_flagged() {
        let ds = vec![ line("你好世界"), line("#歌词#") ];
        assert!(check_song_symbol(&ds).is_empty());
    }
}
