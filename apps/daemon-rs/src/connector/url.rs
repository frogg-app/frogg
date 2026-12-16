//! The few WHATWG URL operations the connector needs (`new URL`, `searchParams.set`,
//! `toString`) for absolute http(s) redirect URIs.

/// The parts of an absolute URL with an authority.
#[derive(Debug, PartialEq)]
pub struct Parts<'a> {
    pub scheme: String,
    /// Lowercased; IPv6 keeps its brackets.
    pub hostname: String,
    /// `scheme://authority`, as written.
    pub origin: &'a str,
    pub path: &'a str,
    pub query: Option<&'a str>,
    pub fragment: Option<&'a str>,
}

pub fn parse(raw: &str) -> Option<Parts<'_>> {
    let (scheme, rest) = raw.split_once("://")?;
    if scheme.is_empty()
        || !scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return None;
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let hostname = if host_port.starts_with('[') {
        &host_port[..=host_port.find(']')?]
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    if hostname.is_empty() || hostname.chars().any(|c| c.is_whitespace()) {
        return None;
    }
    let origin_len = scheme.len() + 3 + authority_end;
    let after = &raw[origin_len..];
    let (before_fragment, fragment) = match after.split_once('#') {
        Some((a, f)) => (a, Some(f)),
        None => (after, None),
    };
    let (path, query) = match before_fragment.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (before_fragment, None),
    };
    Some(Parts {
        scheme: scheme.to_ascii_lowercase(),
        hostname: hostname.to_ascii_lowercase(),
        origin: &raw[..origin_len],
        path,
        query,
        fragment,
    })
}

/// `url.searchParams.set(k, v)` for each pair in order, then `url.toString()`.
pub fn with_params(raw: &str, params: &[(&str, String)]) -> String {
    let Some(parts) = parse(raw) else {
        return raw.to_string();
    };
    let mut pairs: Vec<(String, String)> = parts
        .query
        .map(|q| {
            form_urlencoded::parse(q.as_bytes())
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect()
        })
        .unwrap_or_default();
    for (key, value) in params {
        match pairs.iter().position(|(k, _)| k == key) {
            Some(first) => {
                pairs[first].1 = value.clone();
                let mut i = 0;
                pairs.retain(|(k, _)| {
                    i += 1;
                    i - 1 == first || k != key
                });
            }
            None => pairs.push((key.to_string(), value.clone())),
        }
    }
    let mut serializer = form_urlencoded::Serializer::new(String::new());
    for (k, v) in &pairs {
        serializer.append_pair(k, v);
    }
    let query = serializer.finish();
    let path = if parts.path.is_empty() {
        "/"
    } else {
        parts.path
    };
    let mut out = format!("{}{path}", parts.origin);
    if !query.is_empty() {
        out.push('?');
        out.push_str(&query);
    }
    if let Some(f) = parts.fragment {
        out.push('#');
        out.push_str(f);
    }
    out
}

/// `isAllowedRedirectUri`: https, or http to a loopback host (RFC 8252); no fragment.
pub fn is_allowed_redirect_uri(raw: &str) -> bool {
    let Some(parts) = parse(raw) else {
        return false;
    };
    if parts.fragment.is_some_and(|f| !f.is_empty()) {
        return false;
    }
    match parts.scheme.as_str() {
        "https" => true,
        "http" => matches!(parts.hostname.as_str(), "localhost" | "127.0.0.1" | "[::1]"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirect_uris_follow_rfc_8252() {
        assert!(is_allowed_redirect_uri(
            "https://claude.ai/api/mcp/auth_callback"
        ));
        assert!(is_allowed_redirect_uri("http://127.0.0.1:3000/cb"));
        assert!(is_allowed_redirect_uri("http://LOCALHOST/cb"));
        assert!(is_allowed_redirect_uri("http://[::1]:9/cb"));
        assert!(!is_allowed_redirect_uri("http://evil.example/cb"));
        assert!(!is_allowed_redirect_uri("https://a/cb#frag"));
        assert!(!is_allowed_redirect_uri("javascript:alert(1)"));
        assert!(!is_allowed_redirect_uri("not a url"));
    }

    #[test]
    fn set_params_like_search_params() {
        assert_eq!(
            with_params("https://a.example", &[("code", "x y".into())]),
            "https://a.example/?code=x+y"
        );
        assert_eq!(
            with_params("https://a/cb?code=1&k=2&code=3", &[("code", "n".into())]),
            "https://a/cb?code=n&k=2"
        );
        assert_eq!(
            with_params(
                "http://127.0.0.1:1/cb",
                &[("error", "e".into()), ("state", "s/".into())]
            ),
            "http://127.0.0.1:1/cb?error=e&state=s%2F"
        );
    }
}
