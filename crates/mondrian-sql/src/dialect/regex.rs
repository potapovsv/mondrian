pub(crate) fn validate_java_regex(java_regex: &str) -> Option<()> {
    let quoted = quote_literals_for_validation(java_regex)?;
    let normalized = normalize_leading_flags(&quoted)?;
    ::regex::Regex::new(&normalized).ok()?;
    Some(())
}

pub(crate) fn clean_unicode_aware_case_flag(java_regex: &str) -> String {
    java_regex.replace("|(?u)", "")
}

pub(crate) fn extract_embedded_flags(
    java_regex: &str,
    mapping: &[(char, char)],
) -> (String, String) {
    let Some(end) = java_regex.find(')') else {
        return (java_regex.to_owned(), String::new());
    };
    if !java_regex.starts_with("(?") {
        return (java_regex.to_owned(), String::new());
    }
    let flags = &java_regex[2..end];
    if flags.is_empty() || !flags.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        return (java_regex.to_owned(), String::new());
    }
    let mut mapped = String::new();
    for (java_flag, dialect_flag) in mapping {
        if flags.contains(*java_flag) {
            mapped.push(*dialect_flag);
        }
    }
    (java_regex[end + 1..].to_owned(), mapped)
}

pub(crate) fn strip_quote_markers(java_regex: &str) -> String {
    java_regex.replace("\\Q", "").replace("\\E", "")
}

fn quote_literals_for_validation(java_regex: &str) -> Option<String> {
    let mut remaining = java_regex;
    let mut validated = String::with_capacity(java_regex.len());
    while let Some(start) = remaining.find("\\Q") {
        validated.push_str(&remaining[..start]);
        let after_start = &remaining[start + 2..];
        let end = after_start.find("\\E")?;
        validated.push_str(&::regex::escape(&after_start[..end]));
        remaining = &after_start[end + 2..];
    }
    validated.push_str(remaining);
    Some(validated)
}

fn normalize_leading_flags(java_regex: &str) -> Option<String> {
    if !java_regex.starts_with("(?") {
        return Some(java_regex.to_owned());
    }
    let end = java_regex.find(')')?;
    let flags = &java_regex[2..end];
    if flags.is_empty() || !flags.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        return Some(java_regex.to_owned());
    }
    if !flags.bytes().all(|flag| b"cdimsuxU".contains(&flag)) {
        return None;
    }
    let rust_flags = flags
        .chars()
        .filter(|flag| matches!(flag, 'i' | 'm' | 's' | 'u' | 'x'))
        .collect::<String>();
    let remainder = &java_regex[end + 1..];
    if rust_flags.is_empty() {
        Some(remainder.to_owned())
    } else {
        Some(format!("(?{rust_flags}){remainder}"))
    }
}
