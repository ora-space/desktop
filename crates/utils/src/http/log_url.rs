//! Renders a URL for diagnostic logs without the parts that can carry secrets.

use url::Url;

/// Returns `scheme://host[:port]/path` for `url`, dropping userinfo, the query string and the
/// fragment.
///
/// Logs are exported as-is, and a URL's secrets live exactly in the dropped parts: embedded
/// `user:password@` credentials, and one-time codes or signatures in the query or fragment. The
/// scheme, host and path are enough to tell which resource a log line is about. URLs without an
/// authority (`data:`, `mailto:`) keep only their scheme, because everything after it is opaque
/// and may be the secret itself. A `blob:` URL wraps the origin that built it, so that inner URL
/// is redacted the same way and the origin stays visible. Only one level is unwrapped: a nested
/// `blob:` is page-supplied and would otherwise make the recursion as deep as the input, so it is
/// treated as opaque.
pub fn redacted_for_log(url: &Url) -> String {
    if url.scheme() == "blob"
        && let Ok(inner) = Url::parse(url.path())
        && inner.scheme() != "blob"
    {
        return format!("blob:{}", redacted_for_log(&inner));
    }
    let Some(host) = url.host_str() else {
        return format!("{}:[redacted]", url.scheme());
    };
    let port = url
        .port()
        .map(|port| format!(":{port}"))
        .unwrap_or_default();
    format!("{}://{host}{port}{}", url.scheme(), url.path())
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use url::Url;

    use super::redacted_for_log;

    fn redacted(raw: &str) -> String {
        redacted_for_log(&Url::parse(raw).expect("valid url"))
    }

    #[test]
    fn drops_userinfo_query_and_fragment() {
        assert_eq!(
            redacted(
                "https://alice:s3cret@example.com:8443/auth/callback?code=ONE-TIME&sig=abc#token=xyz"
            ),
            "https://example.com:8443/auth/callback"
        );
    }

    #[test]
    fn keeps_a_plain_url_unchanged() {
        assert_eq!(
            redacted("https://registry.example.com/plugins/python-core.orax"),
            "https://registry.example.com/plugins/python-core.orax"
        );
    }

    #[test]
    fn keeps_only_the_scheme_of_opaque_urls() {
        assert_eq!(
            redacted("data:text/plain;base64,c2VjcmV0"),
            "data:[redacted]"
        );
        assert_eq!(redacted("blob:not-a-url"), "blob:[redacted]");
    }

    #[test]
    fn redacts_the_origin_wrapped_by_a_blob_url() {
        assert_eq!(
            redacted("blob:https://user:pw@example.com/0b8f?sig=abc"),
            "blob:https://example.com/0b8f"
        );
    }

    #[test]
    fn a_nested_blob_url_is_opaque_and_costs_one_parse() {
        assert_eq!(
            redacted("blob:blob:https://user:pw@example.com/0b8f?sig=abc"),
            "blob:[redacted]"
        );
        // A page can hand over thousands of levels; this must neither overflow the stack nor
        // re-parse the remainder at every level.
        let nested = format!("{}https://example.com/x?sig=abc", "blob:".repeat(4000));
        assert_eq!(redacted(&nested), "blob:[redacted]");
    }
}
