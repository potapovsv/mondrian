pub fn redact_credentials(message: &str, database_url: &str) -> String {
    let mut redacted = message.replace(database_url, "<database URL>");
    let Some((_, remainder)) = database_url.split_once("://") else {
        return redacted;
    };
    let authority = remainder.split(['/', '?', '#']).next().unwrap_or_default();
    let Some((user_info, _)) = authority.rsplit_once('@') else {
        return redacted;
    };
    if !user_info.is_empty() {
        redacted = redacted.replace(user_info, "<credentials>");
    }
    let (user, password) = user_info.split_once(':').unwrap_or((user_info, ""));
    for credential in [password, user] {
        if !credential.is_empty() {
            redacted = redacted.replace(credential, "***");
        }
    }
    redacted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn database_errors_do_not_expose_credentials() {
        let url = "postgres://alice:s3cret@localhost/foodmart";
        let error = format!("connection failed for {url}; authentication failed for alice:s3cret");
        let redacted = redact_credentials(&error, url);
        assert!(!redacted.contains("alice"));
        assert!(!redacted.contains("s3cret"));
        assert!(redacted.contains("<database URL>"));
        assert!(redacted.contains("<credentials>"));
    }
}
