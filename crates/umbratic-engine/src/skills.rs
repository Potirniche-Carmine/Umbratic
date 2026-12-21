//! Umbratic's own skills: instructions for recurring work that the lead or the person writes once, and any CLI follows.
//! Each is a Markdown file in `<data>/skills/<name>.md`, its name and description in front matter as Claude Code keeps
//! its own skills. The lead lists them in its brief, and a task names the ones its worker is given under its prompt.

use std::path::{Path, PathBuf};

use crate::model::{SkillText, UmbraticSkill};

/// The longest name a skill may have, in characters.
pub const LONGEST_NAME: usize = 64;
/// The longest description, in characters: one line that says what the skill is for.
pub const LONGEST_DESCRIPTION: usize = 300;
/// The longest body, in characters.
pub const LONGEST_BODY: usize = 20_000;

/// Where the skills are kept.
pub fn folder(data: &Path) -> PathBuf {
    data.join("skills")
}

/// Says what is wrong with a skill's name, if anything is: it is kebab-case, as `weekly-update`.
pub fn check_name(name: &str) -> Result<(), String> {
    let kebab =
        !name.is_empty() && name.split('-').all(|word| !word.is_empty() && word.bytes().all(|letter| letter.is_ascii_lowercase() || letter.is_ascii_digit()));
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

/// Reads a skill file: its front matter's name and description, and the body under it. A file without front matter
/// is all body.
fn parse(text: &str) -> (Option<String>, String, String) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(rest) = text.strip_prefix("---\n").or_else(|| text.strip_prefix("---\r\n")) else {
        return (None, String::new(), text.trim().to_owned());
    };
    let Some(end) = rest.find("\n---") else {
        return (None, String::new(), text.trim().to_owned());
    };
    let (mut name, mut description) = (None, String::new());
    for line in rest[..end].lines() {
        let Some((key, value)) = line.split_once(':') else { continue };
        let value = value.trim().trim_matches(|quote| quote == '"' || quote == '\'').to_owned();
        match key.trim() {
            "name" => name = Some(value),
            "description" => description = value,
            _ => {}
        }
    }
    let body = rest[end + 4..].trim_start_matches(['-']).trim().to_owned();
    (name, description, body)
}

/// A skill as its file holds it.
fn render(name: &str, description: &str, body: &str) -> String {
    format!("---\nname: {name}\ndescription: {description}\n---\n\n{}\n", body.trim())
}

/// Every skill, by name.
pub fn list(folder: &Path) -> Vec<UmbraticSkill> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut out: Vec<UmbraticSkill> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let file = entry.path();
            let name = file.file_name()?.to_str()?.strip_suffix(".md")?.to_owned();
            check_name(&name).ok()?;
            let text = std::fs::read_to_string(&file).ok()?;
            let (_, description, _) = parse(&text);
            Some(UmbraticSkill { name, description })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// The names of every skill, for what says which there are.
fn names(folder: &Path) -> String {
    let all: Vec<String> = list(folder).into_iter().map(|skill| skill.name).collect();
    if all.is_empty() {
        "There are no skills yet.".to_owned()
    } else {
        format!("The skills are {}.", all.join(", "))
    }
}

/// One skill with its body.
pub fn get(folder: &Path, name: &str) -> Result<SkillText, String> {
    let name = name.trim();
    let file = path_of(folder, name)?;
    let text = std::fs::read_to_string(&file).map_err(|_| format!("There is no skill {name}. {}", names(folder)))?;
    let (_, description, body) = parse(&text);
    Ok(SkillText { name: name.to_owned(), description, body })
}

/// Keeps a skill, in place of the one of its name if there is one. The description is one line.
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
    std::fs::create_dir_all(folder).map_err(|error| format!("The skills folder could not be made: {error}."))?;
    // Written beside it and moved into place, so a skill is never read half written.
    let partial = folder.join(format!(".{name}.md.partial"));
    std::fs::write(&partial, render(name, &description, body)).map_err(|error| format!("The skill could not be saved: {error}."))?;
    std::fs::rename(&partial, &file).map_err(|error| format!("The skill could not be saved: {error}."))?;
    Ok(SkillText { name: name.to_owned(), description, body: body.to_owned() })
}

/// Deletes a saved skill by name. Returns `Ok(true)` if removed, `Ok(false)` if it was not found.
pub fn remove(folder: &Path, name: &str) -> Result<bool, String> {
    let name = name.trim();
    let file = path_of(folder, name)?;
    match std::fs::remove_file(&file) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("The skill could not be removed: {error}.")),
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
        assert_eq!(listed.iter().map(|skill| skill.name.as_str()).collect::<Vec<_>>(), ["release-notes", "weekly-update"]);
        let read = get(&folder, "weekly-update").unwrap();
        assert_eq!(read.body, "1. Read the merged PRs.\n2. Write it.");

        // Saved again, it is replaced.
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
        let error = save(&folder, "bigger", "A skill", &"x".repeat(LONGEST_BODY + 1)).unwrap_err();
        assert_eq!(error, "That skill is 20001 characters, and a skill can be at most 20000.");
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
        // Missing skill (even before folder exists) returns Ok(false).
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
