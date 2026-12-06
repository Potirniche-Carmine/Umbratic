//! Who sits where on an automatic team.
//!
//! This is the one place that says which CLI, and which of its models, is the best for a seat now: change it here
//! when that changes. A model is named by its id as its CLI lists it, or by a word of its name for the ones that
//! come after it, and a CLI that lists none of them gives the first model it lists, which is its own default.

use crate::model::ProviderId::{Antigravity, Claude, Codex, Grok};
use crate::model::{Access, Auto, Model, ProviderId, Seat, Speed, TeamChoice, DEFAULT};

/// The lead plans the work and answers the person.
const LEAD: [ProviderId; 4] = [Claude, Codex, Antigravity, Grok];
/// The workers do the tasks, several at a time.
const WORKERS: [ProviderId; 4] = [Antigravity, Claude, Codex, Grok];
/// The reviewer verifies what a worker did, on another CLI than the workers' when there is one: a second opinion.
const REVIEWER: [ProviderId; 4] = [Antigravity, Claude, Codex, Grok];

/// A CLI's best models, the best first.
fn best(id: ProviderId) -> &'static [&'static str] {
    match id {
        Claude => &["fable", "opus"],
        Codex => &["gpt-6.2-astra", "astra"],
        Antigravity => &["gemini-4-neon", "neon"],
        Grok => &[],
    }
}

/// The effort a speed means on a model: low, medium or high, or the nearest of them the model takes.
fn effort(efforts: &[String], speed: Speed) -> String {
    let wanted = match speed {
        Speed::Fast => ["low", "medium", "high"],
        Speed::Balanced => ["medium", "high", "low"],
        Speed::Thorough => ["high", "xhigh", "medium"],
    };
    let taken = wanted.iter().find(|want| efforts.iter().any(|effort| effort == *want)).map(|found| (*found).to_owned());
    taken.or(efforts.first().cloned()).unwrap_or_else(|| DEFAULT.to_owned())
}

/// A CLI that is signed in, with the models it lists.
pub type Connected<'a> = (ProviderId, &'a [Model]);

/// A seat on a CLI: the best of the models it lists, at the effort the speed means.
fn seat((provider, models): Connected, speed: Speed) -> Seat {
    let named = |word: &&str| models.iter().find(|model| [&model.id, &model.label].iter().any(|name| name.to_lowercase().contains(*word)));
    match best(provider).iter().find_map(named).or(models.first()) {
        Some(model) => Seat { provider, model: model.id.clone(), effort: effort(&model.efforts, speed) },
        None => Seat { provider, model: DEFAULT.to_owned(), effort: DEFAULT.to_owned() },
    }
}

/// A team as it works now. One of the person's own is as they chose it. An automatic one sits on the CLIs that are
/// signed in and not switched off, with `most` workers, of whom the lead starts as many as a request needs; while
/// no CLI is signed in it has the seats it keeps.
pub fn seated(team: &TeamChoice, connected: &[Connected], most: usize) -> TeamChoice {
    let Some(auto) = &team.auto else { return team.clone() };
    let on: Vec<Connected> = connected.iter().copied().filter(|(id, _)| !auto.off.contains(id)).collect();
    // When none of the CLIs left on is signed in, the switches do not count: a team on a CLI the person switched
    // off still works, and a team on none does not.
    let (usable, off) = if on.is_empty() { (connected.to_vec(), Vec::new()) } else { (on, auto.off.clone()) };
    let first = |order: &[ProviderId], but: Option<ProviderId>| {
        order.iter().filter(|id| Some(**id) != but).find_map(|id| usable.iter().find(|(connected, _)| connected == id).copied())
    };
    let (Some(lead), Some(workers)) = (first(&LEAD, None), first(&WORKERS, None)) else { return team.clone() };
    let reviewer = first(&REVIEWER, Some(workers.0)).unwrap_or(workers);
    TeamChoice {
        lead: seat(lead, auto.speed),
        workers: vec![seat(workers, auto.speed); most.max(1)],
        reviewer: Some(seat(reviewer, auto.speed)),
        access: team.access,
        auto: Some(Auto { off, speed: auto.speed }),
    }
}

/// The team a folder's first workstream starts with: automatic, keeping the seats it has now, with two workers, for
/// when the person chooses the seats themselves.
pub fn first(connected: &[Connected], access: Access) -> TeamChoice {
    let unchosen = || Seat { provider: Claude, model: DEFAULT.to_owned(), effort: DEFAULT.to_owned() };
    let unseated = TeamChoice { lead: unchosen(), workers: vec![unchosen(); 2], reviewer: Some(unchosen()), access, auto: Some(Auto::default()) };
    seated(&unseated, connected, 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn models(listed: &[(&str, &str, &[&str])]) -> Vec<Model> {
        let model = |(id, label, efforts): &(&str, &str, &[&str])| Model {
            id: (*id).to_owned(),
            label: (*label).to_owned(),
            efforts: efforts.iter().map(|effort| (*effort).to_owned()).collect(),
        };
        listed.iter().map(model).collect()
    }

    /// What a seat is on, as "CLI model effort".
    fn on(seat: &Seat) -> String {
        format!("{} {} {}", seat.provider.as_str(), seat.model, seat.effort)
    }

    #[test]
    fn an_automatic_team_sits_on_the_best_that_is_signed_in() {
        let all = ["low", "medium", "high", "xhigh", "max"];
        let claude = models(&[("fable", "Fable", &all), ("opus", "Opus", &all), ("sonnet", "Sonnet", &all)]);
        // Each lists an older or a lesser model of the same name before its best one.
        let codex = models(&[
            ("gpt-6-astra", "GPT-6 Astra", &["low", "high"]),
            ("gpt-6.2-sol", "GPT-6.2 Sol", &["low", "medium", "high"]),
            ("gpt-6.2-astra", "GPT-6.2 Astra", &["medium", "high"]),
        ]);
        let antigravity =
            models(&[("gemini-pro-orchestrator-neon", "Orchestrator (Neon)", &[]), ("gemini-4-neon", "Gemini 4 Neon", &["low", "high", "xhigh"])]);
        let grok = models(&[("grok-4.6", "grok-4.6", &["low", "medium", "high"]), ("grok-4.5", "grok-4.5", &["low", "medium", "high"])]);
        let (claude, codex, antigravity, grok): (Connected, Connected, Connected, Connected) =
            ((Claude, &claude), (Codex, &codex), (Antigravity, &antigravity), (Grok, &grok));
        let auto = |off: &[ProviderId], speed| first(&[], Access::Auto).auto.map(|_| Auto { off: off.to_vec(), speed });
        let team =
            |connected: &[Connected], off: &[ProviderId], speed| seated(&TeamChoice { auto: auto(off, speed), ..first(&[], Access::Read) }, connected, 3);
        let seats = |team: &TeamChoice| (on(&team.lead), team.workers.iter().map(on).collect::<Vec<_>>().join(", "), on(team.reviewer.as_ref().unwrap()));
        let said = |lead: &str, workers: &str, reviewer: &str| (lead.to_owned(), [workers; 3].join(", "), reviewer.to_owned());

        // Everything signed in: the lead on Claude's best, the workers on Antigravity's, and the reviewer on the next
        // CLI after the workers'. Antigravity's Neon has no medium effort, so balanced is its high.
        let everything = team(&[claude, codex, antigravity, grok], &[], Speed::Balanced);
        assert_eq!(seats(&everything), said("claude fable medium", "antigravity gemini-4-neon high", "claude fable medium"));
        assert_eq!((everything.access, &everything.auto), (Access::Read, &Some(Auto::default())));
        // Without Antigravity the workers are on Claude and the reviewer on Codex, on the model its words name.
        assert_eq!(seats(&team(&[codex, claude], &[], Speed::Thorough)), said("claude fable high", "claude fable high", "codex gpt-6.2-astra high"));
        // One CLI takes every seat. Grok's best is the first model it lists.
        assert_eq!(seats(&team(&[grok], &[], Speed::Fast)), said("grok grok-4.6 low", "grok grok-4.6 low", "grok grok-4.6 low"));
        assert_eq!(seats(&team(&[grok, antigravity], &[], Speed::Fast)).0, "antigravity gemini-4-neon low");
        // A CLI that has not listed its models yet sits on its default.
        assert_eq!(seats(&team(&[(Codex, &[])], &[], Speed::Balanced)).0, "codex default default");

        // A CLI switched off takes no seat, until it is the only one signed in: then the switches do not count.
        let without = team(&[claude, codex, antigravity], &[Claude, Antigravity], Speed::Balanced);
        assert_eq!(seats(&without), said("codex gpt-6.2-astra medium", "codex gpt-6.2-astra medium", "codex gpt-6.2-astra medium"));
        assert_eq!(without.auto.unwrap().off, [Claude, Antigravity]);
        let only = team(&[claude], &[Claude], Speed::Balanced);
        assert_eq!((seats(&only).0.as_str(), only.auto.unwrap().off.len()), ("claude fable medium", 0));

        // With no CLI signed in an automatic team has the seats it keeps, and a team of the person's own is never
        // seated again.
        let kept = TeamChoice { auto: auto(&[Codex], Speed::Fast), ..first(&[claude, codex], Access::Auto) };
        assert_eq!(seated(&kept, &[], 6), kept);
        assert_eq!(
            (on(&kept.lead), kept.workers.len(), on(kept.reviewer.as_ref().unwrap())),
            ("claude fable medium".to_owned(), 2, "codex gpt-6.2-astra medium".to_owned())
        );
        let own = TeamChoice { auto: None, ..kept };
        assert_eq!(seated(&own, &[grok], 6), own);
    }
}
