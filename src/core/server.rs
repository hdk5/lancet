//! The servers lancet knows, and choosing one.

use std::path::Path;

use crate::core::location::find_installs;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Server {
    EN,
    JP,
    KR,
}

impl Server {
    /// In the order to prefer when installs of several servers are found.
    pub const ALL: [Server; 3] = [Server::EN, Server::JP, Server::KR];

    /// The game tag the API and the metadata files use; also the default install folder name.
    pub fn tag(self) -> &'static str {
        match self {
            Server::EN => "Arknights_EN",
            Server::JP => "Arknights_JP",
            Server::KR => "Arknights_KR",
        }
    }

    /// The server with this game tag.
    pub fn from_tag(tag: &str) -> Option<Server> {
        Server::ALL.into_iter().find(|s| s.tag() == tag)
    }

    /// The server for a code such as `en` or `JP`.
    pub fn from_code(code: &str) -> Option<Server> {
        Server::ALL
            .into_iter()
            .find(|s| s.name().eq_ignore_ascii_case(code))
    }

    /// The server code: `EN`, `JP` or `KR`.
    pub fn name(self) -> &'static str {
        match self {
            Server::EN => "EN",
            Server::JP => "JP",
            Server::KR => "KR",
        }
    }

    pub fn api(self) -> &'static str {
        match self {
            Server::EN => "https://api-launcher-en.yo-star.com",
            Server::JP => "https://api-launcher-jp.yo-star.com",
            Server::KR => "https://api-launcher-kr.yo-star.com",
        }
    }

    /// The official launcher's update feed.
    pub fn launcher_feed(self) -> &'static str {
        match self {
            Server::EN => {
                "https://launcher-pkg-ark-en.yo-star.com/install_pkg/game_launcher/Arknights_EN/latest.yml"
            }
            Server::JP => {
                "https://launcher-pkg-ark-jp.yo-star.com/install_pkg/game_launcher/Arknights_JP/latest.yml"
            }
            Server::KR => {
                "https://launcher-pkg-ark-kr.yo-star.com/install_pkg/game_launcher/Arknights_KR/latest.yml"
            }
        }
    }
}

/// Why a server was chosen.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ServerSource {
    /// It was given as an option.
    Given,
    /// Its install was found, and no other server's.
    Install,
    /// Installs of these servers were found, its own among them.
    SeveralInstalls(Vec<Server>),
    /// It's the one for this locale of the user's.
    Locale(String),
    /// Nothing says which one.
    Default,
}

/// Picks the server: the one `given` as an option, else the server of an install found in any
/// state, else the one for the user's `locale`. If several servers have an install,
/// prefer the one for the locale, else EN, then JP. Returns the server and why it was chosen.
pub fn choose_server(
    given: Option<Server>,
    path: Option<&Path>,
    cwd: &Path,
    locale: Option<&str>,
) -> (Server, ServerSource) {
    if let Some(server) = given {
        return (server, ServerSource::Given);
    }
    let found: Vec<Server> = Server::ALL
        .into_iter()
        .filter(|&server| !find_installs(path, cwd, server).is_empty())
        .collect();
    let for_locale = locale.map(server_for_locale);
    match (&found[..], locale) {
        ([], Some(locale)) => (
            server_for_locale(locale),
            ServerSource::Locale(locale.into()),
        ),
        ([], None) => (Server::EN, ServerSource::Default),
        ([server], _) => (*server, ServerSource::Install),
        ([first, ..], _) => {
            let server = found
                .iter()
                .copied()
                .find(|s| Some(*s) == for_locale)
                .unwrap_or(*first);
            (server, ServerSource::SeveralInstalls(found))
        }
    }
}

/// The server for a locale such as `ja-JP` (Windows) or `ja_JP.UTF-8` (POSIX): by its language,
/// the part before the first `-`, `_`, `.` or `@`. `ja` → JP, `ko` → KR, anything else → EN.
fn server_for_locale(locale: &str) -> Server {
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

#[cfg(test)]
mod tests {
    use super::*;

    use std::fs;

    use crate::core::metadata;
    use crate::core::test_util::{test_game, test_target};

    #[test]
    fn server_from_installs() {
        let cwd = test_target("choose").parent().unwrap().to_path_buf();
        let choose = |given| choose_server(given, None, &cwd, None);
        let choose_in = |locale| choose_server(None, None, &cwd, Some(locale));
        assert_eq!(choose(None), (Server::EN, ServerSource::Default));
        assert_eq!(choose(Some(Server::KR)), (Server::KR, ServerSource::Given));
        assert_eq!(
            choose_in("ja-JP"),
            (Server::JP, ServerSource::Locale("ja-JP".into()))
        );
        assert_eq!(choose_in("ko").0, Server::KR);
        assert_eq!(choose_in("en-GB").0, Server::EN);
        assert_eq!(choose_in("jv-ID").0, Server::EN);
        assert_eq!(choose_in("ja_JP.UTF-8").0, Server::JP);
        assert_eq!(choose_in("KO_KR@euro").0, Server::KR);
        assert_eq!(choose_in("ko.UTF-8").0, Server::KR);
        assert_eq!(choose_in("C").0, Server::EN);
        assert_eq!(choose_in("POSIX").0, Server::EN);
        assert_eq!(choose_in("jav_ID").0, Server::EN);

        // An incomplete KR install in Arknights_KR is found.
        let game = test_game();
        let kr = cwd.join("Arknights_KR");
        fs::create_dir(&kr).unwrap();
        metadata::write_manifest(&kr, "Arknights_KR", &game, &[]).unwrap();
        assert_eq!(choose(None), (Server::KR, ServerSource::Install));
        assert_eq!(choose_in("ja").0, Server::KR, "an install beats the locale");

        // The current directory itself holds a JP install: both found, JP preferred.
        metadata::write_config(&cwd, "Arknights_JP", &game).unwrap();
        let both = ServerSource::SeveralInstalls(vec![Server::JP, Server::KR]);
        assert_eq!(choose(None), (Server::JP, both));
        assert_eq!(choose(Some(Server::KR)).0, Server::KR);
        // ... unless the locale picks the other one.
        assert_eq!(choose_in("ko-KR").0, Server::KR);
        assert_eq!(choose_in("en-US").0, Server::JP);

        // With a path given, only that folder counts: its metadata decides.
        assert_eq!(choose_server(None, Some(&kr), &cwd, None).0, Server::KR);
        let empty = cwd.join("empty");
        assert_eq!(
            choose_server(None, Some(&empty), &cwd, Some("ja")).0,
            Server::JP
        );
        // A damaged install still names its server.
        let damaged = cwd.join("damaged");
        fs::create_dir(&damaged).unwrap();
        metadata::write_manifest(&damaged, "Arknights_KR", &game, &[]).unwrap();
        assert_eq!(
            choose_server(None, Some(&damaged), &cwd, None).0,
            Server::KR
        );
        fs::remove_dir_all(&cwd).unwrap();
    }

    #[test]
    fn server_codes() {
        assert_eq!(Server::from_code("jp"), Some(Server::JP));
        assert_eq!(Server::from_code("Kr"), Some(Server::KR));
        assert_eq!(Server::from_code("cn"), None);
        assert_eq!(Server::from_tag("Arknights_KR"), Some(Server::KR));
        assert_eq!(Server::from_tag("Arknights_CN"), None);
        assert_eq!(Server::KR.name(), "KR");
        assert_eq!(Server::KR.tag(), "Arknights_KR");
        assert_eq!(Server::JP.api(), "https://api-launcher-jp.yo-star.com");
    }
}
