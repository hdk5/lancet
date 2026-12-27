//! The official launcher's metadata files in the install folder.
//! Writing them the same way lets the official launcher recognize an install made by lancet.

use std::cmp::Ordering;
use std::fs;
use std::io::Write;
use std::path::Path;

use base64::Engine;
use md5::{Digest, Md5};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::core::api::{FileEntry, GameConfig};
use crate::core::error::{FileAction, FileError, file_error};
use crate::core::files::{replace, tmp_path};
use crate::core::server::Server;

pub const MANIFEST_FILE: &str = "manifest.json";
pub const CONFIG_FILE: &str = "game-launcher-config.json";

/// Fields as written to a file, followed by the `vc` that covers them. It depends on their order,
/// which is the one the official launcher writes them in.
#[derive(Serialize)]
struct WithVc<T> {
    #[serde(flatten)]
    fields: T,
    vc: String,
}

impl<T: Serialize> WithVc<T> {
    fn new(fields: T) -> Self {
        WithVc {
            vc: vc_of(&fields),
            fields,
        }
    }
}

/// `manifest.json`, as written. Its `vc` doesn't cover the files.
#[derive(Serialize)]
struct Manifest<'a> {
    #[serde(flatten)]
    info: WithVc<ManifestInfo<'a>>,
    files: Vec<WithVc<ManifestEntry<'a>>>,
}

/// What `manifest.json` has besides the files.
#[derive(Serialize)]
struct ManifestInfo<'a> {
    name: &'a str,
    version: &'a str,
    basis: &'a str,
}

/// One file of `manifest.json`, as written.
#[derive(Serialize)]
struct ManifestEntry<'a> {
    path: &'a str,
    hash: &'a str,
    size: &'a str,
}

/// `game-launcher-config.json`.
#[derive(Serialize, Deserialize)]
struct Config {
    tag: String,
    name: String,
    params: Vec<String>,
    version: String,
    #[serde(rename = "gameUninstallScript")]
    game_uninstall_script: String,
}

/// `manifest.json`: version info plus the server's file list as received, duplicates included.
pub fn write_manifest(
    dir: &Path,
    server: &Server,
    game: &GameConfig,
    files: &[FileEntry],
) -> Result<(), FileError> {
    let files = files
        .iter()
        .map(|f| {
            WithVc::new(ManifestEntry {
                path: &f.path,
                hash: &f.hash,
                size: &f.size,
            })
        })
        .collect();
    let info = WithVc::new(ManifestInfo {
        name: server.tag,
        version: &game.game_latest_version,
        basis: &game.game_latest_file_path,
    });
    let manifest = Manifest { info, files };
    write_json(&dir.join(MANIFEST_FILE), &manifest)
}

/// `game-launcher-config.json`: what to start and which version is installed.
pub fn write_config(dir: &Path, server: &Server, game: &GameConfig) -> Result<(), FileError> {
    let config = WithVc::new(Config {
        tag: server.tag.into(),
        name: game.game_start_exe_name.clone(),
        params: game.game_start_params.clone(),
        version: game.game_latest_version.clone(),
        game_uninstall_script: game.game_uninstall_script.clone(),
    });
    write_json(&dir.join(CONFIG_FILE), &config)
}

/// The state of an install.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum State {
    /// A `game-launcher-config.json` with a valid `vc`, which says this.
    Complete(Installed),
    /// No such config, but the metadata still names the server, even with a bad `vc`: a new
    /// install that was interrupted, or a damaged install.
    Incomplete,
}

/// The state of the install of `server` in `dir`, if there's one.
pub fn state(dir: &Path, server: &Server) -> Option<State> {
    if let Some(installed) = installed(dir, server) {
        Some(State::Complete(installed))
    } else if tags_named(dir).iter().any(|tag| tag == server.tag) {
        Some(State::Incomplete)
    } else {
        None
    }
}

/// Every game tag the metadata in `dir` names, read even when a `vc` is bad: the config's
/// `tag` and the `name` in `manifest.json`. As text, since it may be one lancet doesn't know.
pub fn tags_named(dir: &Path) -> Vec<String> {
    // Only what's needed: the file list in manifest.json is long.
    #[derive(Deserialize)]
    struct ConfigTag {
        tag: String,
    }
    #[derive(Deserialize)]
    struct ManifestName {
        name: String,
    }
    let config = read_json(&dir.join(CONFIG_FILE)).map(|c: ConfigTag| c.tag);
    let manifest = read_json(&dir.join(MANIFEST_FILE)).map(|m: ManifestName| m.name);
    let mut tags: Vec<String> = config.into_iter().chain(manifest).collect();
    tags.retain(|tag| !tag.is_empty());
    tags.dedup();
    tags
}

/// What a complete install has, and how to start it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Installed {
    pub version: String,
    /// The executable's name, with or without `.exe`.
    pub exe: String,
    pub params: Vec<String>,
}

impl Installed {
    pub fn is_at_least(&self, version: &str) -> bool {
        version_cmp(&self.version, version).is_ge()
    }
}

/// Compares versions like the official launcher: dot-separated parts as integers, so
/// `043.0.0` equals `43.0.0`. Like JavaScript's `parseInt`, a part counts up to its first non-digit.
fn version_cmp(a: &str, b: &str) -> Ordering {
    fn parts(v: &str) -> Vec<u64> {
        v.split('.')
            .map(|p| {
                let digits: String = p.trim().chars().take_while(char::is_ascii_digit).collect();
                digits.parse().unwrap_or(0)
            })
            .collect()
    }
    let (a, b) = (parts(a), parts(b));
    let part = |v: &[u64], i: usize| v.get(i).copied().unwrap_or(0);
    (0..a.len().max(b.len()))
        .map(|i| part(&a, i).cmp(&part(&b, i)))
        .find(|o| o.is_ne())
        .unwrap_or(Ordering::Equal)
}

/// What's installed once an install or update to `game` is done.
impl From<GameConfig> for Installed {
    fn from(game: GameConfig) -> Self {
        Installed {
            version: game.game_latest_version,
            exe: game.game_start_exe_name,
            params: game.game_start_params,
        }
    }
}

/// The install in `dir`, if it holds a complete install of `server`: a
/// `game-launcher-config.json` with its tag and a valid `vc`.
fn installed(dir: &Path, server: &Server) -> Option<Installed> {
    let object = check_vc(read_object(&dir.join(CONFIG_FILE))?)?;
    let config: Config = serde_json::from_value(Value::Object(object)).ok()?;
    (config.tag == server.tag).then_some(Installed {
        version: config.version,
        exe: config.name,
        params: config.params,
    })
}

/// The version a `manifest.json` is for. These two are what the server finds its file list by.
#[derive(Deserialize, PartialEq, Eq, Debug)]
pub struct ManifestHeader {
    pub version: String,
    /// The `game_latest_file_path` of that version.
    pub basis: String,
}

/// The header of the local `manifest.json`, if its `vc` is valid.
pub fn manifest_header(dir: &Path) -> Option<ManifestHeader> {
    let mut manifest = read_object(&dir.join(MANIFEST_FILE))?;
    // The vc doesn't cover the files. Not `remove`, which would change the order of the other keys.
    manifest.shift_remove("files");
    serde_json::from_value(Value::Object(check_vc(manifest)?)).ok()
}

/// The file list of the local `manifest.json`: the entries with a valid `vc`, even if the
/// header's `vc` is bad, like the official launcher. Empty if there's no usable manifest.
pub fn old_files(dir: &Path) -> Vec<FileEntry> {
    let Some(mut manifest) = read_object(&dir.join(MANIFEST_FILE)) else {
        return Vec::new();
    };
    let Some(Value::Array(files)) = manifest.remove("files") else {
        return Vec::new();
    };
    files
        .into_iter()
        .filter_map(|entry| match entry {
            Value::Object(entry) => serde_json::from_value(Value::Object(check_vc(entry)?)).ok(),
            _ => None,
        })
        .collect()
}

/// The official launcher's `vc` checksum:
/// `base64(md5(Object.values(obj).join(";")))`, in the object's own key order, with values
/// turned into text as JavaScript's `join` does.
fn vc_of_object(object: &Map<String, Value>) -> String {
    let mut md5 = Md5::new();
    for (i, value) in object.values().enumerate() {
        if i > 0 {
            md5.update(b";");
        }
        join_text(value, &mut |text| md5.update(text));
    }
    base64::engine::general_purpose::STANDARD.encode(md5.finalize())
}

/// The `vc` of a struct about to be written: its fields in declaration order.
fn vc_of(value: &impl Serialize) -> String {
    match serde_json::to_value(value) {
        Ok(Value::Object(object)) => vc_of_object(&object),
        _ => unreachable!("metadata structs serialize to objects"),
    }
}

/// An object read from a file, without its `vc`, if that matches the other values.
fn check_vc(mut object: Map<String, Value>) -> Option<Map<String, Value>> {
    let vc = object.shift_remove("vc")?;
    (vc == vc_of_object(&object)).then_some(object)
}

/// Passes `push`, piece by piece, the text JavaScript's `Array.prototype.join` turns a value into:
/// `null` becomes `""`, arrays their elements joined by `,` (nested arrays the same way), objects
/// `[object Object]`. Panics on a number that isn't a 64-bit integer: the official launcher doesn't
/// write any yet.
fn join_text(value: &Value, push: &mut impl FnMut(&str)) {
    match value {
        Value::Null => {}
        // JavaScript may write it differently than serde_json, and with the wrong text, a good file
        // would look damaged.
        Value::Number(n) if n.is_f64() => {
            unimplemented!("lancet can't check a file with the number {n}; please report this")
        }
        Value::Bool(_) | Value::Number(_) => push(&value.to_string()),
        Value::String(s) => push(s),
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    push(",");
                }
                join_text(item, push);
            }
        }
        Value::Object(_) => push("[object Object]"),
    }
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

/// A JSON object as written, its keys in file order: `vc` depends on that order, so this is
/// the one place a typed struct won't do.
fn read_object(path: &Path) -> Option<Map<String, Value>> {
    match read_json(path)? {
        Value::Object(object) => Some(object),
        _ => None,
    }
}

/// Two-space indented, like the official launcher's `JSON.stringify(data, null, 2)`. Written
/// atomically: to a temporary file in the same folder, flushed to disk, then
/// renamed over `path`, so `path` is always either the old file or the new one. The temporary
/// file is `<path>.tmp`, as the official launcher names its own; the two never run at once.
fn write_json(path: &Path, value: &impl Serialize) -> Result<(), FileError> {
    let tmp = tmp_path(path);
    let write = || -> std::io::Result<()> {
        let text = serde_json::to_string_pretty(value)?;
        let mut file = fs::File::create(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()
    };
    write().map_err(file_error(FileAction::Write, &tmp))?;
    replace(&tmp, path).map_err(file_error(FileAction::Write, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::json;

    use crate::core::test_util::test_game;

    #[test]
    fn versions() {
        use Ordering::*;
        assert_eq!(version_cmp("043.0.0", "43.0.0"), Equal);
        assert_eq!(version_cmp("43.0.0", "43.0.1"), Less);
        assert_eq!(version_cmp("43.10.0", "43.9.0"), Greater);
        assert_eq!(version_cmp("43.0", "43.0.0"), Equal);
        assert_eq!(version_cmp("38.7.62", "38.7.6"), Greater);
        assert_eq!(version_cmp("44.0.0b", "44.0.0"), Equal);
    }

    /// Expected `vc` values come from a real install written by the official launcher.
    #[test]
    fn matches_official_files() {
        let dir = std::env::temp_dir().join(format!("lancet-metadata-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let game = test_game();
        let files = [FileEntry {
            path: "//Arknights.exe".into(),
            hash: "7513237676524996302".into(),
            size: "675304".into(),
        }];

        write_manifest(&dir, Server::EN, &game, &files).unwrap();
        let text = fs::read_to_string(dir.join(MANIFEST_FILE)).unwrap();
        assert!(
            text.contains(r#""vc": "Q6IZA1v9f0KD05RV+cgCfw==""#),
            "{text}"
        );
        assert!(
            text.contains(r#""vc": "uW+ntTEEk9pZrvSg2s/25A==""#),
            "{text}"
        );
        let old = old_files(&dir);
        assert_eq!(old.len(), 1);
        assert_eq!(old[0].hash, "7513237676524996302");
        let header = manifest_header(&dir).unwrap();
        assert_eq!(header.version, game.game_latest_version);
        assert_eq!(header.basis, game.game_latest_file_path);

        // Only the entries matter: written back without the header, they're still read. An entry
        // with a bad vc is left out.
        let entry = json!({"path": "//Arknights.exe", "hash": "7513237676524996302",
            "size": "675304", "vc": "uW+ntTEEk9pZrvSg2s/25A=="});
        write_json(&dir.join(MANIFEST_FILE), &json!({"files": [entry]})).unwrap();
        assert_eq!(old_files(&dir).len(), 1);
        assert_eq!(manifest_header(&dir), None);
        // A header with a bad vc doesn't count either.
        let header = json!({"name": "Arknights_EN", "version": "1", "basis": "b",
            "vc": "Q6IZA1v9f0KD05RV+cgCfw==", "files": [entry]});
        write_json(&dir.join(MANIFEST_FILE), &header).unwrap();
        assert_eq!(manifest_header(&dir), None);
        assert_eq!(old_files(&dir).len(), 1);
        let bad = json!({"path": "//Arknights.exe", "hash": "7513237676524996302",
            "size": "1", "vc": "uW+ntTEEk9pZrvSg2s/25A=="});
        write_json(&dir.join(MANIFEST_FILE), &json!({"files": [bad]})).unwrap();
        assert!(old_files(&dir).is_empty());

        write_config(&dir, Server::EN, &game).unwrap();
        let text = fs::read_to_string(dir.join(CONFIG_FILE)).unwrap();
        assert!(
            text.contains(r#""vc": "C4wYaAkhlT8UqYaWoy/65Q==""#),
            "{text}"
        );
        let installed = Installed {
            version: "043.0.0".into(),
            exe: "Arknights".into(),
            params: vec![],
        };
        // What's written is also what an install or update reports without reading it back.
        assert_eq!(installed, Installed::from(test_game()));
        assert_eq!(state(&dir, Server::EN), Some(State::Complete(installed)));
        assert_eq!(state(&dir, Server::JP), None);

        let tampered = text.replace("043.0.0", "044.0.0");
        fs::write(dir.join(CONFIG_FILE), tampered).unwrap();
        assert_eq!(state(&dir, Server::EN), Some(State::Incomplete), "bad vc");

        // Only manifest.json: a new install that was interrupted, or the official launcher
        // deleted a bad config.
        write_manifest(&dir, Server::EN, &game, &files).unwrap();
        fs::remove_file(dir.join(CONFIG_FILE)).unwrap();
        assert_eq!(state(&dir, Server::EN), Some(State::Incomplete));
        assert_eq!(state(&dir, Server::JP), None);
        assert_eq!(tags_named(&dir), ["Arknights_EN"]);
        fs::remove_file(dir.join(MANIFEST_FILE)).unwrap();
        assert_eq!(state(&dir, Server::EN), None);
        assert!(tags_named(&dir).is_empty());

        fs::remove_dir_all(&dir).unwrap();
    }

    /// The vc of `object` as written to a file, with `vc` added last.
    fn with_vc(object: Value) -> Value {
        let Value::Object(mut object) = object else {
            unreachable!()
        };
        let vc = vc_of_object(&object);
        object.insert("vc".into(), vc.into());
        Value::Object(object)
    }

    /// Each expected text is what `[value].join()` gives in JavaScript.
    #[test]
    fn values_become_text_like_in_javascript() {
        for (value, expected) in [
            (json!(null), ""),
            (json!(true), "true"),
            (json!(false), "false"),
            (json!(0), "0"),
            (json!(-12), "-12"),
            (json!(7513237676524997000_u64), "7513237676524997000"),
            (json!(""), ""),
            (json!("a,b;c \"d\""), "a,b;c \"d\""),
            (json!("明日方舟"), "明日方舟"),
            (json!([]), ""),
            (json!(["-a"]), "-a"),
            (json!(["-a", "-b"]), "-a,-b"),
            (json!([null, null]), ","),
            (json!([1, [2, [], [3, "x"]], false]), "1,2,,3,x,false"),
            (json!({}), "[object Object]"),
            (json!([{"a": 1}, "b"]), "[object Object],b"),
            // Not supported: `join_text` panics on these.
            // (json!(5.0), "5"),
            // (json!(-2.5), "-2.5"),
            // (json!(-0.0), "0"),
            // (json!(0.000001), "0.000001"),
            // (json!(1e20), "100000000000000000000"),
            // (json!(1e21), "1e+21"),
        ] {
            let mut text = String::new();
            join_text(&value, &mut |part| text.push_str(part));
            assert_eq!(text, expected, "{value}");
        }
    }

    #[test]
    #[should_panic(expected = "lancet can't check a file with the number 2.5")]
    fn a_number_that_is_not_an_integer_panics() {
        join_text(&json!(["x", 2.5]), &mut |_| {});
    }

    #[test]
    fn values_join_like_javascript() {
        let object = json!({"a": null, "b": [1, null, [2, "x"]], "c": true, "d": 5, "e": {}});
        let Value::Object(object) = object else {
            unreachable!()
        };
        let expected = base64::engine::general_purpose::STANDARD
            .encode(Md5::digest(";1,,2,x;true;5;[object Object]"));
        assert_eq!(vc_of_object(&object), expected);
    }

    #[test]
    fn config_checked_in_its_own_key_order() {
        let dir = std::env::temp_dir().join(format!("lancet-vc-order-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(CONFIG_FILE);

        // An extra field the official launcher might add one day is part of the vc, not an error.
        let extra = with_vc(
            json!({"tag": "Arknights_EN", "name": "Arknights", "params": ["-a", "-b"],
            "version": "043.0.0", "gameUninstallScript": "", "newField": "x"}),
        );
        write_json(&path, &extra).unwrap();
        let found = installed(&dir, Server::EN).unwrap();
        assert_eq!(found.params, ["-a", "-b"]);

        // Another key order: valid with the vc computed in that order ...
        let reordered = with_vc(json!({"version": "043.0.0", "tag": "Arknights_EN",
            "name": "Arknights", "params": [], "gameUninstallScript": ""}));
        write_json(&path, &reordered).unwrap();
        assert!(installed(&dir, Server::EN).is_some());

        // ... but not with the vc of the official order.
        let mut wrong = reordered;
        wrong["vc"] = "C4wYaAkhlT8UqYaWoy/65Q==".into();
        write_json(&path, &wrong).unwrap();
        assert!(installed(&dir, Server::EN).is_none());
        fs::remove_dir_all(&dir).unwrap();
    }
}
