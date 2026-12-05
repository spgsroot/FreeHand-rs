//! Every privileged command goes through here. The Tauri capability already restricts the remote
//! origin; this second check pins the caller to the main window and the exact origin the CLI
//! returned, so a path that navigates or redirects elsewhere cannot keep a command channel.

use url::Url;

use crate::origin::Origin;

pub fn trusted(label: &str, page: Result<Url, String>, allowed: Option<&Origin>) -> bool {
    label == "main" && allowed.is_some_and(|allowed| page.is_ok_and(|url| allowed.matches(&url)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_main_window_on_the_exact_origin_is_trusted() {
        let origin = Origin::parse(&Url::parse("http://127.0.0.1:8123/").unwrap()).unwrap();
        let page = || Url::parse("http://127.0.0.1:8123/?token=t#session/s1");
        assert!(trusted(
            "main",
            page().map_err(|e| e.to_string()),
            Some(&origin)
        ));
        assert!(!trusted(
            "notice",
            page().map_err(|e| e.to_string()),
            Some(&origin)
        ));
        assert!(!trusted(
            "preview",
            page().map_err(|e| e.to_string()),
            Some(&origin)
        ));
        assert!(!trusted(
            "preview",
            Ok(Url::parse("http://127.0.0.1:3000/").unwrap()),
            Some(&origin)
        ));
        assert!(!trusted(
            "main",
            Ok(Url::parse("http://127.0.0.1:8124/").unwrap()),
            Some(&origin)
        ));
        assert!(!trusted(
            "main",
            Ok(Url::parse("https://example.com/").unwrap()),
            Some(&origin)
        ));
        assert!(!trusted("main", Err("no page".to_owned()), Some(&origin)));
        assert!(!trusted("main", page().map_err(|e| e.to_string()), None));
    }
}
