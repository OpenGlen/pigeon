//! Find skills: `<name>/SKILL.md` in Pigeon's and Claude Code's skill folders.

use std::path::{Path, PathBuf};

use pigeon_core::skills::{SkillEntry, Source};

use crate::{Dirs, frontmatter};

const MAX_SKILLS: usize = 200;

fn home() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf())
}

/// Folders holding `<sub>` (e.g. "skills" or "agents"), highest priority first:
/// project `.pigeon/<sub>` (nearest first), Pigeon's global folder, project
/// `.claude/<sub>`, then `~/.claude/<sub>`.
pub fn folders(dirs: &Dirs, cwd: &Path, sub: &str) -> Vec<(PathBuf, Source)> {
    folders_with_home(dirs, cwd, sub, home().as_deref())
}

pub fn folders_with_home(
    dirs: &Dirs,
    cwd: &Path,
    sub: &str,
    home: Option<&Path>,
) -> Vec<(PathBuf, Source)> {
    let claude_global = home.map(|h| h.join(".claude").join(sub));
    let mut out: Vec<(PathBuf, Source)> = Vec::new();
    for a in cwd.ancestors() {
        out.push((a.join(".pigeon").join(sub), Source::PigeonProject));
    }
    out.push((dirs.config.join(sub), Source::PigeonGlobal));
    for a in cwd.ancestors() {
        let p = a.join(".claude").join(sub);
        if Some(&p) != claude_global.as_ref() {
            out.push((p, Source::ClaudeProject));
        }
    }
    if let Some(g) = claude_global {
        out.push((g, Source::ClaudeGlobal));
    }
    out.retain(|(p, _)| p.is_dir());
    let mut seen = std::collections::HashSet::new();
    out.retain(|(p, _)| seen.insert(p.canonicalize().unwrap_or_else(|_| p.clone())));
    out
}

/// Read one skill folder.
pub fn read_skill(dir: &Path, source: Source) -> Option<SkillEntry> {
    let path = ["SKILL.md", "skill.md"]
        .iter()
        .map(|f| dir.join(f))
        .find(|p| p.is_file())?;
    let text = std::fs::read_to_string(&path).ok()?;
    let header = frontmatter::parse(&text).unwrap_or_default();
    let name = header
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(String::from)
        .or_else(|| dir.file_name().map(|n| n.to_string_lossy().into_owned()))?;
    let description = header
        .get("description")
        .and_then(|v| v.as_str())
        .map(|d| d.trim().to_string())
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| {
            pigeon_core::skills::strip_frontmatter(&text)
                .lines()
                .map(|l| l.trim().trim_start_matches('#').trim())
                .find(|l| !l.is_empty())
                .unwrap_or("")
                .chars()
                .take(200)
                .collect()
        });
    Some(SkillEntry {
        name,
        description,
        path,
        dir: dir.to_path_buf(),
        source,
        enabled: true,
    })
}

/// Skills in the given folders; the first one with a name wins. Sorted by name.
pub fn discover_in(folders: &[(PathBuf, Source)], disabled: &[String]) -> Vec<SkillEntry> {
    let mut out: Vec<SkillEntry> = Vec::new();
    for (folder, source) in folders {
        let Ok(rd) = std::fs::read_dir(folder) else {
            continue;
        };
        let mut dirs: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        for d in dirs {
            if out.len() >= MAX_SKILLS {
                break;
            }
            if let Some(mut s) = read_skill(&d, *source)
                && !out.iter().any(|x| x.name == s.name)
            {
                s.enabled = !disabled.contains(&s.name);
                out.push(s);
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// All skills for a project, with `[skills] disabled` applied.
pub fn discover(dirs: &Dirs, cwd: &Path, disabled: &[String]) -> Vec<SkillEntry> {
    discover_in(&folders(dirs, cwd, "skills"), disabled)
}

/// Switch a skill on or off in the global config (`[skills] disabled`), keeping comments.
pub fn set_enabled(dirs: &Dirs, name: &str, enabled: bool) -> anyhow::Result<()> {
    let file = dirs.config_file();
    let global = if file.exists() {
        crate::read_file(&file)?
    } else {
        Default::default()
    };
    let mut disabled = global.skills.disabled.clone();
    disabled.retain(|n| n != name);
    if !enabled {
        disabled.push(name.to_string());
    }
    let arr: toml_edit::Array = disabled.iter().map(|s| s.as_str()).collect();
    crate::rules::set_setting(&file, "skills.disabled", Some(toml_edit::Value::Array(arr)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(root: &Path, dir: &str, text: &str) {
        let d = root.join(dir);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("SKILL.md"), text).unwrap();
    }

    #[test]
    fn priority_dedupe_and_disable() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().join("home");
        let proj = home.join("work/app");
        let dirs = Dirs {
            config: t.path().join("cfg"),
            data: t.path().join("data"),
            state: t.path().join("state"),
        };
        skill(
            &proj.join(".pigeon/skills"),
            "deploy",
            "---\nname: deploy\ndescription: project deploy\n---\nsteps",
        );
        skill(
            &dirs.config.join("skills"),
            "deploy",
            "---\nname: deploy\ndescription: global deploy\n---\n",
        );
        skill(&dirs.config.join("skills"), "notes", "# Take notes\nbody");
        skill(
            &home.join(".claude/skills"),
            "pdf",
            "---\nname: pdf\ndescription: >\n  Read PDF\n  files\n---\nUse pdftotext.",
        );
        skill(
            &proj.join(".claude/skills"),
            "pdf",
            "---\nname: pdf\ndescription: project claude pdf\n---\n",
        );
        let f = folders_with_home(&dirs, &proj, "skills", Some(&home));
        assert_eq!(
            f.iter().map(|(_, s)| *s).collect::<Vec<_>>(),
            vec![
                Source::PigeonProject,
                Source::PigeonGlobal,
                Source::ClaudeProject,
                Source::ClaudeGlobal
            ]
        );
        let all = discover_in(&f, &["notes".to_string()]);
        let names: Vec<_> = all
            .iter()
            .map(|s| (s.name.as_str(), s.description.as_str(), s.enabled))
            .collect();
        assert_eq!(
            names,
            vec![
                ("deploy", "project deploy", true),
                ("notes", "Take notes", false),
                ("pdf", "project claude pdf", true)
            ]
        );
        assert_eq!(all[0].body().unwrap(), "steps");
        let msg = pigeon_core::skills::expand_command(&all, "/deploy to staging").unwrap();
        assert!(msg.contains("steps") && msg.ends_with("The user's request: to staging"));
        assert!(
            pigeon_core::skills::expand_command(&all, "/notes").is_none(),
            "disabled skills can't be started"
        );
        assert!(pigeon_core::skills::expand_command(&all, "/nope").is_none());
    }
}
