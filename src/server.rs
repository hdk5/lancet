//! The servers lancet knows, and choosing one.

use std::path::Path;

use crate::location::find_installs;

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

/// Picks the server: `--server`, else the server of an install found in any
/// state, else the one for the user's `locale`. If several servers have an install,
/// prefer the one for the locale, else EN, then JP. Returns the server and why it was chosen.
pub fn choose_server(
    flag: Option<Server>,
    path: Option<&Path>,
    cwd: &Path,
    locale: Option<&str>,
) -> (Server, String) {
    if let Some(server) = flag {
        return (server, "from --server".into());
    }
    let found: Vec<Server> = Server::ALL
        .into_iter()
        .filter(|&server| !find_installs(path, cwd, server).is_empty())
        .collect();
    let for_locale = locale.map(server_for_locale);
    match (&found[..], locale) {
        ([], Some(locale)) => (server_for_locale(locale), format!("from locale {locale}")),
        ([], None) => (Server::EN, "default".into()),
        ([server], _) => (*server, "install found".into()),
        ([first, ..], _) => {
            let server = found
                .iter()
                .copied()
                .find(|s| Some(*s) == for_locale)
                .unwrap_or(*first);
            let names: Vec<&str> = found.iter().map(|s| s.name()).collect();
            let why = format!(
                "installs found for {}; choose another with --server",
                names.join(", ")
            );
            (server, why)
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

    use crate::metadata;
    use crate::test_util::{test_game, test_target};

    #[test]
    fn server_from_installs() {
        let cwd = test_target("choose").parent().unwrap().to_path_buf();
        let choose = |flag| choose_server(flag, None, &cwd, None);
        let choose_in = |locale| choose_server(None, None, &cwd, Some(locale));
        assert_eq!(choose(None), (Server::EN, "default".into()));
        assert_eq!(choose(Some(Server::KR)).0, Server::KR);
        assert_eq!(choose_in("ja-JP"), (Server::JP, "from locale ja-JP".into()));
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
        assert_eq!(choose(None), (Server::KR, "install found".into()));
        assert_eq!(choose_in("ja").0, Server::KR, "an install beats the locale");

        // The current directory itself holds a JP install: both found, JP preferred.
        metadata::write_config(&cwd, "Arknights_JP", &game).unwrap();
        let (server, why) = choose(None);
        assert_eq!(server, Server::JP);
        assert!(why.contains("JP, KR"), "{why}");
        assert_eq!(choose(Some(Server::KR)).0, Server::KR);
        // ... unless the locale picks the other one.
        assert_eq!(choose_in("ko-KR").0, Server::KR);
        assert_eq!(choose_in("en-US").0, Server::JP);

        // With --path, only that folder counts: its metadata decides.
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
        assert_eq!(Server::KR.name(), "KR");
        assert_eq!(Server::KR.tag(), "Arknights_KR");
        assert_eq!(Server::JP.api(), "https://api-launcher-jp.yo-star.com");
    }
}
