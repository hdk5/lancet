//! The servers lancet knows.

#[derive(PartialEq, Eq, Debug)]
pub struct Server {
    /// The server code, such as `EN`.
    pub name: &'static str,
    /// The game tag the API and the metadata files use; also the default install folder name.
    pub tag: &'static str,
    /// The address of the launcher API.
    pub api: &'static str,
    /// The official launcher's update feed.
    pub launcher_feed: &'static str,
}

impl Server {
    pub const EN: &'static Server = &Server {
        name: "EN",
        tag: "Arknights_EN",
        api: "https://api-launcher-en.yo-star.com",
        launcher_feed: "https://launcher-pkg-ark-en.yo-star.com/install_pkg/game_launcher/Arknights_EN/latest.yml",
    };

    pub const JP: &'static Server = &Server {
        name: "JP",
        tag: "Arknights_JP",
        api: "https://api-launcher-jp.yo-star.com",
        launcher_feed: "https://launcher-pkg-ark-jp.yo-star.com/install_pkg/game_launcher/Arknights_JP/latest.yml",
    };

    pub const KR: &'static Server = &Server {
        name: "KR",
        tag: "Arknights_KR",
        api: "https://api-launcher-kr.yo-star.com",
        launcher_feed: "https://launcher-pkg-ark-kr.yo-star.com/install_pkg/game_launcher/Arknights_KR/latest.yml",
    };

    /// In the order to prefer when installs of several servers are found.
    pub const ALL: [&'static Server; 3] = [Server::EN, Server::JP, Server::KR];

    /// The server with this game tag.
    pub fn from_tag(tag: &str) -> Option<&'static Server> {
        Server::ALL.into_iter().find(|s| s.tag == tag)
    }

    /// The server for a code such as `en` or `JP`.
    pub fn from_code(code: &str) -> Option<&'static Server> {
        Server::ALL
            .into_iter()
            .find(|s| s.name.eq_ignore_ascii_case(code))
    }

    /// The server for a locale such as `ja-JP` (Windows) or `ja_JP.UTF-8` (POSIX): by its language,
    /// the part before the first `-`, `_`, `.` or `@`. `ja` → JP, `ko` → KR, anything else → EN.
    pub fn for_locale(locale: &str) -> &'static Server {
        let language = locale
            .split(['-', '_', '.', '@'])
            .next()
            .unwrap_or_default();
        if language.eq_ignore_ascii_case("ja") {
            Server::JP
        } else if language.eq_ignore_ascii_case("ko") {
            Server::KR
        } else {
            Server::EN
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_codes() {
        assert_eq!(Server::from_code("jp"), Some(Server::JP));
        assert_eq!(Server::from_code("Kr"), Some(Server::KR));
        assert_eq!(Server::from_code("cn"), None);
        assert_eq!(Server::from_tag("Arknights_KR"), Some(Server::KR));
        assert_eq!(Server::from_tag("Arknights_CN"), None);
    }

    #[test]
    fn addresses_are_https() {
        // The client only insists on HTTPS if these do.
        for server in Server::ALL {
            for url in [server.api, server.launcher_feed] {
                assert!(url.starts_with("https://"), "{url}");
            }
        }
    }

    #[test]
    fn server_for_locale() {
        assert_eq!(Server::for_locale("ja-JP"), Server::JP);
        assert_eq!(Server::for_locale("ko"), Server::KR);
        assert_eq!(Server::for_locale("en-GB"), Server::EN);
        assert_eq!(Server::for_locale("jv-ID"), Server::EN);
        assert_eq!(Server::for_locale("ja_JP.UTF-8"), Server::JP);
        assert_eq!(Server::for_locale("KO_KR@euro"), Server::KR);
        assert_eq!(Server::for_locale("ko.UTF-8"), Server::KR);
        assert_eq!(Server::for_locale("C"), Server::EN);
        assert_eq!(Server::for_locale("POSIX"), Server::EN);
        assert_eq!(Server::for_locale("jav_ID"), Server::EN);
    }
}
