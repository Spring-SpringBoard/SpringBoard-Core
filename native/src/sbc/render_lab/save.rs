//! A renderer's request to write effect files into its game's folder (`"kind":"save"`). The
//! game runs sandboxed and cannot write; the editor can, but only here: files under the
//! game's `fx/`, in a game opened from a folder (`.sdd`), never through a symlink out of it.
//! Format: see the game's `shipcore::lab::wire::save`.

use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub(crate) struct SaveFile {
    /// Archive path, `/`-separated, e.g. `fx/effects/impact.lua`.
    pub path: String,
    pub text: String,
    /// FNV-1a of the file as the game read it, 16 hex digits; `None` for a new file.
    pub was: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct SaveRequest {
    #[serde(default)]
    pub effect: String,
    pub files: Vec<SaveFile>,
}

/// The folders a mounted game may be: every `.sdd` under the data dirs' `games/`.
pub(crate) fn game_folders(data_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for dir in data_dirs {
        let Ok(entries) = fs::read_dir(dir.join("games")) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(root) = entry.path().canonicalize() else {
                continue;
            };
            let sdd = root
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".sdd"));
            if sdd && root.is_dir() && !out.contains(&root) {
                out.push(root);
            }
        }
    }
    out
}

/// The data dirs the engine reads games from: the write dir and `SPRING_DATADIR`'s.
pub(crate) fn data_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![crate::sbc::project::status_bar::write_dir()];
    if let Some(more) = std::env::var_os("SPRING_DATADIR") {
        dirs.extend(std::env::split_paths(&more));
    }
    dirs
}

fn fnv(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// An archive path the editor may write: relative, plain names, under `fx/`, a `.lua` file.
fn allowed(path: &str) -> Result<&Path, String> {
    let as_path = Path::new(path);
    let plain = !path.is_empty()
        && !path.contains('\\')
        && !path.contains('\0')
        && as_path
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..");
    if !plain {
        return Err(format!("{path}: not a plain path inside the game"));
    }
    if !path.starts_with("fx/") || !path.ends_with(".lua") {
        return Err(format!("{path}: only .lua files under fx/ are written"));
    }
    Ok(as_path)
}

/// Where `path` goes in `root`, checked: its folder exists and is inside `root/fx` once links
/// are followed, and the file itself, if there, is a plain file and no link.
fn target(root: &Path, path: &Path) -> Result<PathBuf, String> {
    let fx = root
        .join("fx")
        .canonicalize()
        .map_err(|_| format!("{}: no fx/ folder", root.display()))?;
    let wanted = root.join(path);
    let parent = wanted
        .parent()
        .and_then(|p| p.canonicalize().ok())
        .ok_or_else(|| format!("{}: its folder does not exist", path.display()))?;
    if !parent.starts_with(&fx) {
        return Err(format!("{}: leads out of the game's fx/", path.display()));
    }
    let file = parent.join(wanted.file_name().unwrap_or_default());
    if let Ok(meta) = fs::symlink_metadata(&file) {
        if !meta.file_type().is_file() {
            return Err(format!("{}: not a plain file", path.display()));
        }
    }
    Ok(file)
}

/// Lines `before` has that `after` lacks, and the other way round: a diff's `-` and `+`.
pub(crate) fn lines_changed(before: &str, after: &str) -> (usize, usize) {
    let a: Vec<&str> = before.lines().collect();
    let b: Vec<&str> = after.lines().collect();
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (a, b) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
    let mut row = vec![0usize; b.len() + 1];
    for x in a {
        let mut diagonal = 0;
        for (j, y) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = if x == y {
                diagonal + 1
            } else {
                above.max(row[j])
            };
            diagonal = above;
        }
    }
    let common = row[b.len()];
    (a.len() - common, b.len() - common)
}

/// The one folder among `folders` holding the files as the game read them.
fn game_folder(request: &SaveRequest, folders: &[PathBuf]) -> Result<PathBuf, String> {
    let read = |root: &Path, file: &SaveFile| fs::read(root.join(&file.path)).ok();
    let holding: Vec<&PathBuf> = folders
        .iter()
        .filter(|root| {
            request
                .files
                .iter()
                .all(|f| f.was.is_none() || read(root, f).is_some())
        })
        .collect();
    let same: Vec<&PathBuf> = holding
        .iter()
        .copied()
        .filter(|root| {
            request.files.iter().all(|f| match &f.was {
                None => true,
                Some(was) => read(root, f).is_some_and(|b| format!("{:016x}", fnv(&b)) == *was),
            })
        })
        .collect();
    match (holding.len(), same.as_slice()) {
        (_, [one]) => Ok((*one).clone()),
        (0, _) => Err(
            "the game is not opened from a folder (.sdd) under the data dirs' games/".to_string(),
        ),
        (_, []) => Err("the file changed on disk since the game read it: reload, then save".into()),
        (_, many) => Err(format!(
            "{} game folders hold these files; not guessing which",
            many.len()
        )),
    }
}

/// Write the request's files into the game's folder among `folders`; every check passes
/// before any file is written. The status line's account of it.
pub(crate) fn write(request: &SaveRequest, folders: &[PathBuf]) -> Result<String, String> {
    if request.files.is_empty() {
        return Err("nothing to write".into());
    }
    let paths = request
        .files
        .iter()
        .map(|f| allowed(&f.path))
        .collect::<Result<Vec<_>, _>>()?;
    let root = game_folder(request, folders)?;
    let mut plan = Vec::new();
    for (file, path) in request.files.iter().zip(paths) {
        let at = target(&root, path)?;
        let before = match (&file.was, at.exists()) {
            (None, true) => return Err(format!("{}: exists already", file.path)),
            (None, false) => None,
            (Some(_), _) => {
                Some(fs::read_to_string(&at).map_err(|e| format!("{}: {e}", file.path))?)
            }
        };
        plan.push((file, at, before));
    }
    let mut said = Vec::new();
    for (file, at, before) in plan {
        // Written beside it and moved over it: a failed write leaves the old file whole.
        let temporary = at.with_file_name(format!(
            ".{}.sbsave",
            at.file_name().and_then(|n| n.to_str()).unwrap_or("effect")
        ));
        fs::write(&temporary, &file.text)
            .and_then(|()| {
                if let Ok(meta) = fs::metadata(&at) {
                    fs::set_permissions(&temporary, meta.permissions())?;
                }
                fs::rename(&temporary, &at)
            })
            .map_err(|e| {
                let _ = fs::remove_file(&temporary);
                format!("{}: {e}", file.path)
            })?;
        said.push(match before {
            None => format!("{} (new, {} lines)", file.path, file.text.lines().count()),
            Some(before) => match lines_changed(&before, &file.text) {
                (0, 0) => format!("{} (unchanged)", file.path),
                (removed, added) => format!("{} (-{removed} +{added} lines)", file.path),
            },
        });
    }
    let what = if request.effect.is_empty() {
        String::new()
    } else {
        format!("`{}`: ", request.effect)
    };
    Ok(format!(
        "saved {what}{}; git diff shows the change",
        said.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A game folder in a fresh scratch dir, linked from a data dir's `games/` as a launcher
    /// links it, with one effect file and the index.
    struct Fixture {
        base: PathBuf,
        data: PathBuf,
        game: PathBuf,
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            let base =
                std::env::temp_dir().join(format!("sbc_lab_save_{name}_{}", std::process::id()));
            let game = base.join("src/game.sdd");
            fs::create_dir_all(game.join("fx/effects")).unwrap();
            fs::write(game.join("fx/index.lua"), "return { effects = {} }\n").unwrap();
            fs::write(
                game.join("fx/effects/a.lua"),
                "-- a\nreturn { name = \"a\" }\n",
            )
            .unwrap();
            let data = base.join("data");
            fs::create_dir_all(data.join("games")).unwrap();
            std::os::unix::fs::symlink(&game, data.join("games/game.sdd")).unwrap();
            Self { base, data, game }
        }

        fn folders(&self) -> Vec<PathBuf> {
            game_folders(std::slice::from_ref(&self.data))
        }

        fn was(&self, path: &str) -> Option<String> {
            Some(format!(
                "{:016x}",
                fnv(&fs::read(self.game.join(path)).unwrap())
            ))
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    fn one(path: &str, text: &str, was: Option<String>) -> SaveRequest {
        SaveRequest {
            effect: "a".into(),
            files: vec![SaveFile {
                path: path.into(),
                text: text.into(),
                was,
            }],
        }
    }

    #[test]
    fn a_file_the_game_read_is_written_in_its_folder() {
        let f = Fixture::new("write");
        let was = f.was("fx/effects/a.lua");
        let request = one("fx/effects/a.lua", "-- a\nreturn { name = \"b\" }\n", was);
        let said = write(&request, &f.folders()).unwrap();
        assert!(said.contains("fx/effects/a.lua (-1 +1 lines)"), "{said}");
        assert_eq!(
            fs::read_to_string(f.game.join("fx/effects/a.lua")).unwrap(),
            "-- a\nreturn { name = \"b\" }\n"
        );
        // Saved again from what the game read before: the file has moved on since.
        let again = write(&request, &f.folders()).unwrap_err();
        assert!(again.contains("changed on disk"), "{again}");
    }

    #[test]
    fn a_new_file_is_written_once_and_with_the_index() {
        let f = Fixture::new("new");
        let request = SaveRequest {
            effect: "c".into(),
            files: vec![
                SaveFile {
                    path: "fx/effects/c.lua".into(),
                    text: "return { name = \"c\" }\n".into(),
                    was: None,
                },
                SaveFile {
                    path: "fx/index.lua".into(),
                    text: "return { effects = { \"fx/effects/c.lua\" } }\n".into(),
                    was: f.was("fx/index.lua"),
                },
            ],
        };
        let said = write(&request, &f.folders()).unwrap();
        assert!(said.contains("fx/effects/c.lua (new, 1 lines)"), "{said}");
        assert!(f.game.join("fx/effects/c.lua").is_file());
        let request = one("fx/effects/c.lua", "x", None);
        assert!(write(&request, &f.folders())
            .unwrap_err()
            .contains("exists already"));
    }

    #[test]
    fn nothing_is_written_outside_the_games_fx() {
        let f = Fixture::new("outside");
        let was = f.was("fx/effects/a.lua");
        for path in [
            "../game.sdd/fx/effects/a.lua",
            "fx/../fx/effects/a.lua",
            "fx/./effects/a.lua",
            "/etc/passwd.lua",
            "fx\\effects\\a.lua",
            "modinfo.lua",
            "fx/effects/a.txt",
            "fx//effects/a.lua",
        ] {
            let error = write(&one(path, "x", was.clone()), &f.folders()).unwrap_err();
            assert!(error.contains(path), "{path}: {error}");
        }
        // A link inside fx/ to a folder outside it.
        let outside = f.base.join("outside");
        fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, f.game.join("fx/away")).unwrap();
        let error = write(&one("fx/away/b.lua", "x", None), &f.folders()).unwrap_err();
        assert!(error.contains("out of the game's fx/"), "{error}");
        assert!(!outside.join("b.lua").exists());
        // A file that is itself a link, even to a file in the tree.
        std::os::unix::fs::symlink(
            f.game.join("fx/effects/a.lua"),
            f.game.join("fx/effects/l.lua"),
        )
        .unwrap();
        let error = write(&one("fx/effects/l.lua", "x", was), &f.folders()).unwrap_err();
        assert!(error.contains("not a plain file"), "{error}");
        assert_eq!(
            fs::read_to_string(f.game.join("fx/effects/a.lua")).unwrap(),
            "-- a\nreturn { name = \"a\" }\n"
        );
    }

    #[test]
    fn a_game_not_opened_from_a_folder_is_not_written() {
        let f = Fixture::new("archive");
        let request = one("fx/effects/a.lua", "x", Some("0".repeat(16)));
        assert!(write(&request, &[])
            .unwrap_err()
            .contains("not opened from a folder"));
        let error = write(&request, &f.folders()).unwrap_err();
        assert!(error.contains("changed on disk"), "{error}");
    }

    #[test]
    fn the_changed_lines_are_counted() {
        assert_eq!(lines_changed("a\nb\nc\n", "a\nB\nc\n"), (1, 1));
        assert_eq!(lines_changed("a\nb\n", "a\nb\nc\n"), (0, 1));
        assert_eq!(lines_changed("same", "same"), (0, 0));
    }
}
