//! 调整时间轴：把某一物理行起的所有 Dialogue 行的开始/结束时间整体平移。
use super::{parse_time_cs, preprocess};

/// 厘秒 → "H:MM:SS.CS"（小时不补零，与 ASS 惯例一致）。
pub fn format_time_cs(cs: u32) -> String {
    let (h, rest) = (cs / 360_000, cs % 360_000);
    let (m, rest) = (rest / 6_000, rest % 6_000);
    let (s, c) = (rest / 100, rest % 100);
    format!("{h}:{m:02}:{s:02}.{c:02}")
}

#[derive(Debug, PartialEq)]
pub struct ShiftOutcome {
    /// 平移后的全文（\n 换行、无 BOM，与编辑器写回一致）。
    pub content: String,
    /// 实际改动的 Dialogue 行数。
    pub shifted: usize,
    /// 提前后不足 0、被截到 0:00:00.00 的行数。
    pub clamped: usize,
}

/// 物理行号 >= from_line 的 Dialogue 行，Start/End 各加 delta_cs 厘秒（负数为提前）。
/// 只替换这两个字段，其余字段与正文原样保留；时间解析失败的行不动。
pub fn shift_timeline(content: &str, from_line: usize, delta_cs: i64) -> ShiftOutcome {
    let mut shifted = 0;
    let mut clamped = 0;
    let mut out: Vec<String> = Vec::new();
    for (idx, line) in preprocess(content).lines().enumerate() {
        let no = idx + 1;
        if no < from_line || !line.starts_with("Dialogue:") {
            out.push(line.to_string());
            continue;
        }
        let rest = &line["Dialogue:".len()..];
        let mut parts: Vec<&str> = rest.splitn(10, ',').collect();
        let times = (parts.len() == 10)
            .then(|| (parse_time_cs(parts[1].trim()), parse_time_cs(parts[2].trim())));
        let Some((Some(s), Some(e))) = times else {
            out.push(line.to_string());
            continue;
        };
        let mut hit_zero = false;
        let mut move_by = |t: u32| {
            let v = t as i64 + delta_cs;
            if v < 0 { hit_zero = true; }
            format_time_cs(v.clamp(0, u32::MAX as i64) as u32)
        };
        let (ns, ne) = (move_by(s), move_by(e));
        if hit_zero { clamped += 1; }
        parts[1] = &ns;
        parts[2] = &ne;
        out.push(format!("Dialogue:{}", parts.join(",")));
        shifted += 1;
    }
    let mut s = out.join("\n");
    s.push('\n');
    ShiftOutcome { content: s, shifted, clamped }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASS: &str = "[Events]\r\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\r\n\
Dialogue: 0,0:00:01.00,0:00:02.50,Default,,0,0,0,,第一句\r\n\
Dialogue: 0,0:00:03.00,0:00:04.00,Default,,0,0,0,,第二句，带逗号, and comma\r\n\
Comment: 0,0:00:05.00,0:00:06.00,Default,,0,0,0,,注释\r\n\
Dialogue: 0,0:00:07.00,0:00:08.00,Default,,0,0,0,,第三句\r\n";

    #[test]
    fn formats_time() {
        assert_eq!(format_time_cs(0), "0:00:00.00");
        assert_eq!(format_time_cs(6_125), "0:01:01.25");
        assert_eq!(format_time_cs(3_600_000), "10:00:00.00");
    }

    #[test]
    fn delays_from_line_and_keeps_earlier_lines() {
        let r = shift_timeline(ASS, 4, 125);
        assert_eq!(r.shifted, 2);
        assert_eq!(r.clamped, 0);
        assert!(r.content.contains("Dialogue: 0,0:00:01.00,0:00:02.50,Default,,0,0,0,,第一句\n"));
        assert!(r.content.contains("Dialogue: 0,0:00:04.25,0:00:05.25,Default,,0,0,0,,第二句，带逗号, and comma\n"));
        assert!(r.content.contains("Comment: 0,0:00:05.00,0:00:06.00,"), "Comment 行不动");
        assert!(r.content.contains("Dialogue: 0,0:00:08.25,0:00:09.25,"));
    }

    #[test]
    fn advances_and_clamps_at_zero() {
        let r = shift_timeline(ASS, 1, -250);
        assert_eq!(r.shifted, 3);
        assert_eq!(r.clamped, 1);
        assert!(r.content.contains("Dialogue: 0,0:00:00.00,0:00:00.00,Default,,0,0,0,,第一句\n"));
        assert!(r.content.contains("Dialogue: 0,0:00:00.50,0:00:01.50,"));
    }

    #[test]
    fn leaves_unparsable_times_alone() {
        let src = "Dialogue: 0,abc,0:00:02.00,Default,,0,0,0,,坏时间\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,好\n";
        let r = shift_timeline(src, 1, 100);
        assert_eq!(r.shifted, 1);
        assert!(r.content.contains("Dialogue: 0,abc,0:00:02.00,Default,,0,0,0,,坏时间\n"));
        assert!(r.content.contains("Dialogue: 0,0:00:02.00,0:00:03.00,"));
    }

    #[test]
    fn crosses_ten_hours() {
        let r = shift_timeline("Dialogue: 0,9:59:59.99,9:59:59.99,Default,,0,0,0,,x\n", 1, 1);
        assert!(r.content.contains("Dialogue: 0,10:00:00.00,10:00:00.00,"));
    }
}
