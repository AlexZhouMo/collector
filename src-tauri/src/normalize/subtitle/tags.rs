//! ASS 样式覆盖标签 `{...}`：规整文字时保护标签内容；画布统一后换算标签里的坐标和字号，
//! 或去掉字号改用统一样式。

use crate::normalize::subtitle::preprocess;

/// 输出字幕的画布尺寸（PlayResX, PlayResY）。
pub const OUTPUT_RES: (u32, u32) = (1280, 720);

/// 标签内容的占位符：Unicode 非字符，正文里不会出现，也不受任何文字规则影响。
const MASK: &str = "\u{FDD0}";

/// 逐个替换 `{...}` 里的内容，花括号和标签外的文字不动；没有闭合的 `{` 不算标签。
fn map_tags(s: &str, mut f: impl FnMut(&str) -> String) -> String {
    filter_map_tags(s, |tag| Some(f(tag)))
}

/// 同 `map_tags`，但 `f` 返回 None 时连花括号一起删掉这个标签。
/// 删掉后如果左边是行首或空格，右边的空格也去掉，不会并出多余的空格。
fn filter_map_tags(s: &str, mut f: impl FnMut(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('{') {
        let Some(len) = rest[open..].find('}') else { break };
        let close = open + len;
        out.push_str(&rest[..open]);
        let tag = f(&rest[open + 1..close]);
        rest = &rest[close + 1..];
        match tag {
            Some(tag) => {
                out.push('{');
                out.push_str(&tag);
                out.push('}');
            }
            None if out.is_empty() || out.ends_with(' ') => rest = rest.trim_start_matches(' '),
            None => {}
        }
    }
    out.push_str(rest);
    out
}

/// 把每个标签的内容换成占位符，`{...}` 的外形保留（依赖花括号的规则照常生效）。
pub fn mask_tags(s: &str) -> String {
    map_tags(s, |_| MASK.to_string())
}

/// 对文字应用规整 `f`，标签内容原样保留。整段一次处理而不是按标签切开，
/// 引号配对等跨标签的规则才不会断。`f` 不能删除标签或改变它们的先后顺序。
pub fn with_tags_protected(s: &str, f: impl FnOnce(&str) -> String) -> String {
    let mut saved = Vec::new();
    let masked = map_tags(s, |tag| {
        saved.push(tag.to_string());
        MASK.to_string()
    });
    let mut saved = saved.into_iter();
    map_tags(&f(&masked), |tag| match tag {
        MASK => saved.next().unwrap_or_default(),
        other => other.to_string(),
    })
}

/// 原文的画布尺寸。缺省规则与 libass 一致：两边都没写（或 ≤ 0）按 384×288；
/// 只写了一边就按 4:3 推另一边，其中 1280 与 1024 互相对应。
pub fn script_resolution(content: &str) -> (u32, u32) {
    let (mut x, mut y) = (0u32, 0u32);
    for line in preprocess(content).lines().take_while(|l| l.trim() != "[Events]") {
        let Some((key, value)) = line.split_once(':') else { continue };
        let value = value.trim().parse().unwrap_or(0);
        match key.trim() {
            "PlayResX" => x = value,
            "PlayResY" => y = value,
            _ => {}
        }
    }
    match (x, y) {
        (0, 0) => (384, 288),
        (1280, 0) => (1280, 1024),
        (0, 1024) => (1280, 1024),
        (x, 0) => (x, (x as u64 * 3 / 4).max(1) as u32),
        (0, y) => ((y as u64 * 4 / 3).max(1) as u32, y),
        both => both,
    }
}

/// 把标签里的坐标从原画布 `from` 换算到 `OUTPUT_RES`：`\pos` `\org` `\move` 与矩形 `\clip` `\iclip`
/// （包括写在 `\t(...)` 里的）。时间参数、矢量 `\clip`、写法不合法的坐标都不动。
pub fn scale_tag_coords(s: &str, from: (u32, u32)) -> String {
    if from == OUTPUT_RES {
        return s.to_string();
    }
    let scale = (
        f64::from(OUTPUT_RES.0) / f64::from(from.0),
        f64::from(OUTPUT_RES.1) / f64::from(from.1),
    );
    map_tags(s, |tag| scale_in_tag(tag, scale))
}

fn scale_in_tag(tag: &str, scale: (f64, f64)) -> String {
    /// (标签名, 允许的参数个数)
    const COORD_TAGS: &[(&str, &[usize])] = &[
        ("pos(", &[2]),
        ("org(", &[2]),
        ("move(", &[4, 6]),
        ("clip(", &[4]),
        ("iclip(", &[4]),
    ];
    let mut out = String::with_capacity(tag.len() + 8);
    let mut rest = tag;
    while let Some(slash) = rest.find('\\') {
        let (before, after) = rest.split_at(slash + 1);
        out.push_str(before);
        rest = after;
        let scaled = COORD_TAGS.iter().find_map(|(name, counts)| {
            let args_on = after.strip_prefix(name)?;
            let (args, tail) = args_on.split_once(')')?;
            Some((*name, scale_args(args, counts, scale)?, tail))
        });
        if let Some((name, args, tail)) = scaled {
            out.push_str(&format!("{name}{args})"));
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

/// 换算一组参数：前 4 个是坐标（x、y 交替），其余是时间，原样保留。个数不对或不是数字返回 None。
fn scale_args(args: &str, counts: &[usize], (sx, sy): (f64, f64)) -> Option<String> {
    let args: Vec<&str> = args.split(',').map(str::trim).collect();
    if !counts.contains(&args.len()) {
        return None;
    }
    let scaled: Option<Vec<String>> = args.iter().enumerate().map(|(i, arg)| {
        let value: f64 = arg.parse().ok().filter(|v: &f64| v.is_finite())?;
        Some(match i {
            0 | 2 => format_number(value * sx),
            1 | 3 => format_number(value * sy),
            _ => arg.to_string(),
        })
    }).collect();
    scaled.map(|v| v.join(","))
}

/// 是否特意排了位置：标签里有 `\pos(` 或 `\move(`（只有 `\an` 的不算）。
pub fn is_positioned(s: &str) -> bool {
    let mut found = false;
    map_tags(s, |tag| {
        found |= tag.contains("\\pos(") || tag.contains("\\move(");
        String::new()
    });
    found
}

/// 去掉标签里的字号 `\fs…`（含 `\fs+2`、`\fs`），改用样式统一的字号；因此变空的 `{}` 一并删掉。
pub fn remove_font_size(s: &str) -> String {
    filter_map_tags(s, |tag| {
        let kept = map_font_size(tag, |_| None);
        (kept == tag || !kept.trim().is_empty()).then_some(kept)
    })
}

/// 把标签里的字号从原画布 `from` 换算到 `OUTPUT_RES`（按高度比例，与 libass 一致）。
/// `\fs+2`、`\fs-2`（相对当前字号）和 `\fs`（恢复默认）与画布无关，不动。
pub fn scale_font_size(s: &str, from: (u32, u32)) -> String {
    if from == OUTPUT_RES {
        return s.to_string();
    }
    let scale = f64::from(OUTPUT_RES.1) / f64::from(from.1);
    map_tags(s, |tag| map_font_size(tag, |size| {
        let absolute = size.starts_with(|c: char| c.is_ascii_digit() || c == '.');
        match size.parse::<f64>() {
            Ok(v) if absolute => Some(format_number(v * scale)),
            _ => Some(size.to_string()),
        }
    }))
}

/// 逐个替换一个标签里 `\fs` 的数值（可能为空），`f` 返回 None 时删掉整个 `\fs…`。
/// `\fscx` `\fscy` `\fsp` 是缩放和字距，不是字号。
fn map_font_size(tag: &str, f: impl Fn(&str) -> Option<String>) -> String {
    const NAME: &str = "\\fs";
    let mut out = String::with_capacity(tag.len() + 4);
    let mut rest = tag;
    while let Some(at) = rest.find(NAME) {
        out.push_str(&rest[..at]);
        let after = &rest[at + NAME.len()..];
        if after.starts_with(|c: char| c.is_ascii_alphabetic()) {
            out.push_str(NAME);
            rest = after;
            continue;
        }
        let end = after
            .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '+' | '-')))
            .unwrap_or(after.len());
        if let Some(size) = f(&after[..end]) {
            out.push_str(NAME);
            out.push_str(&size);
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// 坐标、字号最多保留三位小数，整数不带小数点。
fn format_number(v: f64) -> String {
    ((v * 1000.0).round() / 1000.0).to_string()
}
