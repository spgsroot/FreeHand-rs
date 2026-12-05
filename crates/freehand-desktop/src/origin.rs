//! What the shell considers its own page, and what it opens elsewhere.

use url::Url;

/// A page origin: scheme, host and port, with no user information.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    scheme: String,
    host: String,
    port: u16,
}

impl Origin {
    pub fn parse(url: &Url) -> Option<Self> {
        if !url.username().is_empty() || url.password().is_some() {
            return None;
        }
        let scheme = url.scheme();
        if scheme != "http" && scheme != "https" {
            return None;
        }
        let host = url.host_str()?.to_ascii_lowercase();
        let port = url.port_or_known_default()?;
        Some(Self {
            scheme: scheme.to_owned(),
            host,
            port,
        })
    }

    /// Exact origin equality; no prefix or suffix matching.
    pub fn matches(&self, url: &Url) -> bool {
        Self::parse(url).is_some_and(|other| &other == self)
    }

    pub fn port(&self) -> u16 {
        self.port
    }
}

/// A loopback development page. The preview window is the only view that admits these URLs;
/// the main window must stay on its exact service origin.
pub fn preview_target(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && matches!(url.host_str(), Some("127.0.0.1") | Some("localhost"))
        && url.port().is_some()
        && url.username().is_empty()
        && url.password().is_none()
}

/// A loopback preview that cannot be the service itself, even through the other loopback name.
pub fn preview_target_for(url: &Url, service: Option<&Origin>) -> bool {
    preview_target(url)
        && !service.is_some_and(|service| url.port_or_known_default() == Some(service.port()))
}

/// The CLI's contract: HTTP, exactly 127.0.0.1, an explicit port, and a non-empty token query.
pub fn service_origin(url: &Url) -> Result<(Origin, String), String> {
    if url.scheme() != "http" {
        return Err("The CLI returned an address that is not http.".to_owned());
    }
    if url.host_str() != Some("127.0.0.1") {
        return Err("The CLI returned an address that is not 127.0.0.1.".to_owned());
    }
    if url.port().is_none() {
        return Err("The CLI returned an address without a port.".to_owned());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("The CLI returned an address with user information.".to_owned());
    }
    let token = url
        .query_pairs()
        .find(|(name, _)| name == "token")
        .map(|(_, value)| value.into_owned())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "The CLI returned an invalid local service address.".to_owned())?;
    let origin = Origin::parse(url)
        .ok_or_else(|| "The CLI returned an invalid local service address.".to_owned())?;
    Ok((origin, token))
}

/// Links the model writes open in the browser; nothing else leaves the window.
pub fn external_target(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn origin_is_exact_including_port() {
        let origin = Origin::parse(&url("http://127.0.0.1:8123/?token=t")).unwrap();
        assert!(origin.matches(&url("http://127.0.0.1:8123/#session/s1")));
        assert!(!origin.matches(&url("http://127.0.0.1:8124/")));
        assert!(!origin.matches(&url("https://127.0.0.1:8123/")));
        assert!(!origin.matches(&url("http://localhost:8123/")));
        assert!(!origin.matches(&url("http://127.0.0.1.evil:8123/")));
        assert!(!origin.matches(&url("http://127.0.0.1:8123@evil.example/")));
    }

    #[test]
    fn service_address_must_be_exact_loopback_http_with_a_token() {
        assert!(service_origin(&url("http://127.0.0.1:1/?token=x")).is_ok());
        for bad in [
            "https://127.0.0.1:1/?token=x",
            "http://localhost:1/?token=x",
            "http://127.0.0.1/?token=x",
            "http://127.0.0.1:1/",
            "http://127.0.0.1:1/?token=",
            "http://user@127.0.0.1:1/?token=x",
            "file:///tmp/web.json",
        ] {
            assert!(service_origin(&url(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn previews_are_loopback_and_never_the_service_port() {
        let service = Origin::parse(&url("http://127.0.0.1:8123/?token=t")).unwrap();
        for allowed in [
            "http://127.0.0.1:3000/",
            "https://localhost:8443/workbench?x=1",
        ] {
            assert!(
                preview_target_for(&url(allowed), Some(&service)),
                "{allowed}"
            );
        }
        for blocked in [
            "https://example.com/",
            "http://127.0.0.1/",
            "http://user@127.0.0.1:3000/",
            "file:///tmp/page.html",
            "http://localhost:8123/",
        ] {
            assert!(
                !preview_target_for(&url(blocked), Some(&service)),
                "{blocked}"
            );
        }
    }

    #[test]
    fn only_http_links_leave_the_window() {
        assert!(external_target(&url("https://example.com/a")));
        assert!(external_target(&url("http://example.com/a")));
        assert!(!external_target(&url("file:///etc/passwd")));
        assert!(!external_target(&url("mailto:dev@example.com")));
        assert!(!external_target(&url("javascript:alert(1)")));
    }
}
