//! Umbratic's own skills: Markdown files in `<data>/skills/<name>.md` with YAML front matter.

use std::path::{Path, PathBuf};

use crate::artifacts::write_atomic;
use crate::model::{SkillText, UmbraticSkill};

pub const LONGEST_NAME: usize = 64;
pub const LONGEST_DESCRIPTION: usize = 300;
pub const LONGEST_BODY: usize = 20_000;

pub fn folder(data: &Path) -> PathBuf {
    data.join("skills")
}

pub fn check_name(name: &str) -> Result<(), String> {
    let kebab = !name.is_empty() && name.split('-').all(|w| !w.is_empty() && w.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()));
    if !kebab || name.len() > LONGEST_NAME {
        return Err(format!(
            "`{name}` cannot name a skill: use lowercase letters, digits and single dashes, at most {LONGEST_NAME} characters, as weekly-update."
        ));
    }
    Ok(())
}

fn path_of(folder: &Path, name: &str) -> Result<PathBuf, String> {
    check_name(name)?;
    Ok(folder.join(format!("{name}.md")))
}

fn parse(text: &str) -> (Option<String>, String, String) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(rest) = text.strip_prefix("---\n").or_else(|| text.strip_prefix("---\r\n")) else {
        return (None, String::new(), text.trim().to_owned());
    };
    let Some(end) = rest.find("\n---") else {
        return (None, String::new(), text.trim().to_owned());
    };
    let (mut name, mut description) = (None, String::new());
    for (k, v) in rest[..end].lines().filter_map(|l| l.split_once(':')) {
        let v = v.trim().trim_matches(['"', '\'']).to_owned();
        match k.trim() {
            "name" => name = Some(v),
            "description" => description = v,
            _ => {}
        }
    }
    (name, description, rest[end + 4..].trim_start_matches('-').trim().to_owned())
}

pub fn list(folder: &Path) -> Vec<UmbraticSkill> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut out: Vec<UmbraticSkill> = entries
        .flatten()
        .filter_map(|e| {
            let file = e.path();
            let name = file.file_name()?.to_str()?.strip_suffix(".md")?.to_owned();
            check_name(&name).ok()?;
            let (_, description, _) = parse(&std::fs::read_to_string(&file).ok()?);
            Some(UmbraticSkill { name, description })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub fn get(folder: &Path, name: &str) -> Result<SkillText, String> {
    let name = name.trim();
    let file = path_of(folder, name)?;
    let text = std::fs::read_to_string(&file).map_err(|_| {
        let all: Vec<String> = list(folder).into_iter().map(|s| s.name).collect();
        let tail = if all.is_empty() { "There are no skills yet.".to_owned() } else { format!("The skills are {}.", all.join(", ")) };
        format!("There is no skill {name}. {tail}")
    })?;
    let (_, description, body) = parse(&text);
    Ok(SkillText { name: name.to_owned(), description, body })
}

pub fn save(folder: &Path, name: &str, description: &str, body: &str) -> Result<SkillText, String> {
    let name = name.trim();
    let file = path_of(folder, name)?;
    let description = description.split_whitespace().collect::<Vec<_>>().join(" ");
    if description.is_empty() {
        return Err("A skill needs a description: a line that says what it is for and when to use it.".to_owned());
    }
    if description.chars().count() > LONGEST_DESCRIPTION {
        return Err(format!("A skill's description can be at most {LONGEST_DESCRIPTION} characters."));
    }
    let body = body.trim();
    if body.is_empty() {
        return Err("A skill needs a body: the instructions to follow.".to_owned());
    }
    let length = body.chars().count();
    if length > LONGEST_BODY {
        return Err(format!("That skill is {length} characters, and a skill can be at most {LONGEST_BODY}."));
    }
    std::fs::create_dir_all(folder).map_err(|e| format!("The skills folder could not be made: {e}."))?;
    let rendered = format!("---\nname: {name}\ndescription: {description}\n---\n\n{body}\n");
    write_atomic(&file, rendered.as_bytes()).map_err(|e| format!("The skill could not be saved: {e}."))?;
    Ok(SkillText { name: name.to_owned(), description, body: body.to_owned() })
}

pub fn remove(folder: &Path, name: &str) -> Result<bool, String> {
    let file = path_of(folder, name.trim())?;
    match std::fs::remove_file(&file) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("The skill could not be removed: {e}.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skills_are_saved_read_and_listed() {
        let scratch = tempfile::tempdir().unwrap();
        let folder = folder(scratch.path());
        assert!(list(&folder).is_empty());

        let saved = save(&folder, "weekly-update", "Write the weekly update\nfor the team", "1. Read the merged PRs.\n2. Write it.").unwrap();
        assert_eq!(saved.description, "Write the weekly update for the team");
        let text = std::fs::read_to_string(folder.join("weekly-update.md")).unwrap();
        assert!(text.starts_with("---\nname: weekly-update\ndescription: Write the weekly update for the team\n---\n\n1. Read"), "{text}");
        save(&folder, "release-notes", "Write release notes", "From the commits since the last tag.").unwrap();

        let listed = list(&folder);
        assert_eq!(listed.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["release-notes", "weekly-update"]);
        assert_eq!(get(&folder, "weekly-update").unwrap().body, "1. Read the merged PRs.\n2. Write it.");

        save(&folder, "weekly-update", "Write the weekly update", "Shorter.").unwrap();
        assert_eq!(get(&folder, "weekly-update").unwrap().body, "Shorter.");
        assert_eq!(list(&folder).len(), 2);
        assert_eq!(get(&folder, "triage-bug").unwrap_err(), "There is no skill triage-bug. The skills are release-notes, weekly-update.");
    }

    #[test]
    fn names_and_sizes_are_checked() {
        let scratch = tempfile::tempdir().unwrap();
        let folder = folder(scratch.path());
        for bad in ["", "Weekly", "weekly_update", "-weekly", "weekly-", "weekly--update", "../escape", "a b", &"a".repeat(65)] {
            assert!(save(&folder, bad, "A skill", "Do it.").is_err(), "{bad:?} was taken");
        }
        assert!(save(&folder, &"a".repeat(64), "A skill", "Do it.").is_ok());
        assert!(save(&folder, "triage-bug2", "A skill", "Do it.").is_ok());
        assert!(save(&folder, "blank", "  ", "Do it.").is_err());
        assert!(save(&folder, "blank", "A skill", " \n ").is_err());
        assert!(save(&folder, "big", "A skill", &"x".repeat(LONGEST_BODY)).is_ok());
        assert_eq!(
            save(&folder, "bigger", "A skill", &"x".repeat(LONGEST_BODY + 1)).unwrap_err(),
            "That skill is 20001 characters, and a skill can be at most 20000."
        );
        assert!(get(&folder, "../umbratic").is_err());
    }

    #[test]
    fn a_skill_file_written_by_hand_is_read() {
        let (name, description, body) = parse("---\nname: triage-bug\ndescription: \"Triage a bug report\"\nallowed-tools: Read\n---\n\nReproduce it first.\n");
        assert_eq!((name.as_deref(), description.as_str(), body.as_str()), (Some("triage-bug"), "Triage a bug report", "Reproduce it first."));
        assert_eq!(parse("Just a body.").2, "Just a body.");
    }

    #[test]
    fn skills_can_be_removed_safely() {
        let scratch = tempfile::tempdir().unwrap();
        let folder = folder(scratch.path());
        assert_eq!(remove(&folder, "missing-skill"), Ok(false));

        save(&folder, "weekly-update", "Write the weekly update", "1. Read merged PRs.").unwrap();
        save(&folder, "release-notes", "Write release notes", "From commits.").unwrap();
        assert_eq!(remove(&folder, " weekly-update "), Ok(true));
        assert_eq!(remove(&folder, "weekly-update"), Ok(false));
        assert_eq!(list(&folder).iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["release-notes"]);

        for bad in ["", "../escape", "Weekly", "weekly_update", "a/b", &"a".repeat(65)] {
            assert!(remove(&folder, bad).is_err(), "{bad:?} should be rejected");
        }
    }
}
