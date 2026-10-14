/// One line, at most `max` chars, with `...` when cut (ASCII: the viewer font lacks `…`).
pub fn truncate(s: &str, max: usize) -> String {
    let line = s
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if line.chars().count() <= max {
        line.to_string()
    } else {
        let cut: String = line.chars().take(max.saturating_sub(3)).collect();
        format!("{}...", cut.trim_end())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_first_nonblank_line() {
        assert_eq!(truncate("\n  \n  hello  \nworld", 10), "hello");
        assert_eq!(truncate("", 10), "");
    }

    #[test]
    fn cuts_long_lines_with_ascii_ellipsis() {
        let t = truncate(&"x".repeat(50), 10);
        assert_eq!(t, "xxxxxxx...");
        assert_eq!(truncate("ab cd ef", 6), "ab...");
    }
}
