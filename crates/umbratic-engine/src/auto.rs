//! Who sits where on an automatic team.
//!
//! This is the one place that says which CLI, and which of its models, is the best for a seat now: change it here
//! when that changes. The lead and the reviewer sit on a CLI's strongest model, and the workers on the one its maker
//! has it use when none is chosen. A model is named by its id as its CLI lists it, or by words of its name for the
//! ones that come after it, and a CLI that lists none of them gives the first model it lists.

use crate::model::ProviderId::{Antigravity, Claude, Codex, Grok};
use crate::model::{Access, Auto, Limit, Model, ProviderId, Seat, Speed, TeamChoice, DEFAULT};

/// The lead plans the work and answers the person.
const LEAD: [ProviderId; 4] = [Claude, Codex, Antigravity, Grok];
/// The workers do the tasks, several at a time.
const WORKERS: [ProviderId; 4] = [Antigravity, Claude, Codex, Grok];
/// The reviewer verifies what a worker did, on another CLI than the workers' when there is one: a second opinion.
const REVIEWER: [ProviderId; 4] = [Antigravity, Claude, Codex, Grok];

/// A CLI's strongest models, the strongest first, where that is another one than its `usual`: for the lead and the
/// reviewer.
fn strongest(id: ProviderId) -> &'static [&'static str] {
    match id {
        Claude => &["fable"],
        Codex => &["gpt-6.2-astra", "astra"],
        Antigravity | Grok => &[],
    }
}

/// The model a CLI's maker has it use when none is chosen: for the workers, who do most of the work, and for a seat
/// whose CLI has none of its strongest.
fn usual(id: ProviderId) -> &'static [&'static str] {
    match id {
        Claude => &["opus"],
        Codex => &["gpt-6.2-sol", "sol"],
        // Neon on the plans that have it, which are the ones it is listed for, and Hydrogen on the others. Its
        // orchestrator, which is named after Neon too, is a team of its own and not a seat on this one.
        Antigravity => &["gemini-4-neon", "gemini 4 neon", "hydrogen"],
        // The first model it lists is its default.
        Grok => &[],
    }
}

/// A CLI that is signed in: the models it lists, and the usage limits it reports.
#[derive(Clone, Copy)]
pub struct Connected<'a> {
    pub id: ProviderId,
    pub models: &'a [Model],
    pub limits: &'a [Limit],
}

/// Whether the account has a model its CLI lists. Claude Code lists Fable for every account, and on a plan without
/// it bills it to usage credits without asking: an account that has it reports a usage limit of its own for it.
fn included(connected: Connected, model: &Model) -> bool {
    let limited = || connected.limits.iter().filter_map(|limit| limit.label.as_deref()).any(|label| label.to_lowercase().contains("fable"));
    connected.id != Claude || model.id != "fable" || limited()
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

/// A seat on a CLI, at the effort the speed means: on its strongest model the account has when the seat is a
/// `strong` one, and else on its usual one.
fn seat(connected: Connected, strong: bool, speed: Speed) -> Seat {
    let named = |name: &&str| {
        let has = |model: &&Model| [&model.id, &model.label].iter().any(|said| said.to_lowercase().contains(*name));
        let models = || connected.models.iter().filter(|model| included(connected, model));
        models().find(|model| model.id == *name).or_else(|| models().find(has))
    };
    let wanted = if strong { strongest(connected.id) } else { &[] };
    match wanted.iter().chain(usual(connected.id)).find_map(named).or(connected.models.first()) {
        Some(model) => Seat { provider: connected.id, model: model.id.clone(), effort: effort(&model.efforts, speed) },
        None => Seat { provider: connected.id, model: DEFAULT.to_owned(), effort: DEFAULT.to_owned() },
    }
}

/// A team as it works now. One of the person's own is as they chose it. An automatic one sits on the CLIs that are
/// signed in and not switched off, with `most` workers, of whom the lead starts as many as a request needs; while
/// no CLI is signed in it has the seats it keeps.
pub fn seated(team: &TeamChoice, connected: &[Connected], most: usize) -> TeamChoice {
    let Some(auto) = &team.auto else { return team.clone() };
    let on: Vec<Connected> = connected.iter().copied().filter(|connected| !auto.off.contains(&connected.id)).collect();
    // When none of the CLIs left on is signed in, the switches do not count: a team on a CLI the person switched
    // off still works, and a team on none does not.
    let (usable, off) = if on.is_empty() { (connected.to_vec(), Vec::new()) } else { (on, auto.off.clone()) };
    let first = |order: &[ProviderId], but: Option<ProviderId>| {
        order.iter().filter(|id| Some(**id) != but).find_map(|id| usable.iter().find(|connected| connected.id == *id).copied())
    };
    let (Some(lead), Some(workers)) = (first(&LEAD, None), first(&WORKERS, None)) else { return team.clone() };
    let reviewer = first(&REVIEWER, Some(workers.id)).unwrap_or(workers);
    TeamChoice {
        lead: seat(lead, true, auto.speed),
        workers: vec![seat(workers, false, auto.speed); most.max(1)],
        reviewer: Some(seat(reviewer, true, auto.speed)),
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
        let claude = models(&[("opus", "Opus", &all), ("fable", "Fable", &all), ("sonnet", "Sonnet", &all)]);
        // Each lists an older or a lesser model of the same name before the one that is meant.
        let codex = models(&[
            ("gpt-6-astra", "GPT-6 Astra", &["low", "high"]),
            ("gpt-6.1-sol", "GPT-6.1 Sol", &["low", "medium"]),
            ("gpt-6.2-sol", "GPT-6.2 Sol", &["low", "medium", "high"]),
            ("gpt-6.2-astra", "GPT-6.2 Astra", &["medium", "high"]),
        ]);
        let listed = models(&[
            ("gemini-pro-orchestrator-neon", "Orchestrator (Neon)", &[]),
            ("gemini-4-hydrogen", "Gemini 4 Hydrogen", &["low", "medium", "high"]),
            ("gemini-4-neon-max", "Gemini 4 Neon (Deep)", &[]),
            ("gemini-4-neon", "Gemini 4 Neon", &["low", "high", "xhigh"]),
        ]);
        let grok = models(&[("grok-4.7", "grok-4.7", &["low", "medium", "high"]), ("grok-4.6", "grok-4.6", &["low", "medium", "high"])]);
        let limit = |label: Option<&str>| Limit { minutes: 10_080, used: 1.0, resets_at: None, label: label.map(str::to_owned) };
        let (weekly, fable) = ([limit(None), limit(Some("Opus weekly limit"))], [limit(None), limit(Some("Fable weekly limit"))]);
        let connected = |id, models, limits| Connected { id, models, limits };
        // Claude Code on a plan with Fable and on one without, and the others, whose limits say nothing of a model.
        let (claude, plain) = (connected(Claude, &claude, &fable), connected(Claude, &claude, &weekly));
        let (codex, antigravity, grok) = (connected(Codex, &codex, &[]), connected(Antigravity, &listed, &[]), connected(Grok, &grok, &[]));
        let auto = |off: &[ProviderId], speed| Some(Auto { off: off.to_vec(), speed });
        let team =
            |connected: &[Connected], off: &[ProviderId], speed| seated(&TeamChoice { auto: auto(off, speed), ..first(&[], Access::Read) }, connected, 3);
        let seats = |team: &TeamChoice| (on(&team.lead), team.workers.iter().map(on).collect::<Vec<_>>().join(", "), on(team.reviewer.as_ref().unwrap()));
        let said = |lead: &str, workers: &str, reviewer: &str| (lead.to_owned(), [workers; 3].join(", "), reviewer.to_owned());

        // Everything signed in: the lead on Claude's strongest, the workers on Antigravity's usual, and the reviewer
        // on the next CLI after the workers'. Antigravity's Neon has no medium effort, so balanced is its high.
        let everything = team(&[claude, codex, antigravity, grok], &[], Speed::Balanced);
        assert_eq!(seats(&everything), said("claude fable medium", "antigravity gemini-4-neon high", "claude fable medium"));
        assert_eq!((everything.access, &everything.auto), (Access::Read, &Some(Auto::default())));
        // Without Antigravity the workers are on Claude's usual model and the reviewer on Codex's strongest.
        assert_eq!(seats(&team(&[codex, claude], &[], Speed::Thorough)), said("claude fable high", "claude opus high", "codex gpt-6.2-astra high"));
        // On a plan without Fable, Claude's strongest is its usual one. Codex's workers are on its usual one too.
        assert_eq!(seats(&team(&[plain], &[], Speed::Balanced)), said("claude opus medium", "claude opus medium", "claude opus medium"));
        assert_eq!(seats(&team(&[codex], &[], Speed::Balanced)), said("codex gpt-6.2-astra medium", "codex gpt-6.2-sol medium", "codex gpt-6.2-astra medium"));
        // One CLI takes every seat. Grok's is the first model it lists, and Antigravity's without Neon is Hydrogen.
        assert_eq!(seats(&team(&[grok], &[], Speed::Fast)), said("grok grok-4.7 low", "grok grok-4.7 low", "grok grok-4.7 low"));
        assert_eq!(seats(&team(&[grok, antigravity], &[], Speed::Fast)).0, "antigravity gemini-4-neon low");
        let free = connected(Antigravity, &listed[..2], &[]);
        assert_eq!(seats(&team(&[free], &[], Speed::Balanced)).1, ["antigravity gemini-4-hydrogen medium"; 3].join(", "));
        // A CLI that has not listed its models yet sits on its default.
        assert_eq!(seats(&team(&[connected(Codex, &[], &[])], &[], Speed::Balanced)).0, "codex default default");

        // A CLI switched off takes no seat, until it is the only one signed in: then the switches do not count.
        let without = team(&[claude, codex, antigravity], &[Claude, Antigravity], Speed::Balanced);
        assert_eq!(seats(&without), said("codex gpt-6.2-astra medium", "codex gpt-6.2-sol medium", "codex gpt-6.2-astra medium"));
        assert_eq!(without.auto.unwrap().off, [Claude, Antigravity]);
        let only = team(&[claude], &[Claude], Speed::Balanced);
        assert_eq!((seats(&only).0.as_str(), only.auto.unwrap().off.len()), ("claude fable medium", 0));

        // With no CLI signed in an automatic team has the seats it keeps, and a team of the person's own is never
        // seated again.
        let kept = TeamChoice { auto: auto(&[Codex], Speed::Fast), ..first(&[claude, codex], Access::Auto) };
        assert_eq!(seated(&kept, &[], 6), kept);
        assert_eq!(
            (on(&kept.lead), kept.workers.iter().map(on).collect::<Vec<_>>(), on(kept.reviewer.as_ref().unwrap())),
            ("claude fable medium".to_owned(), vec!["claude opus medium".to_owned(); 2], "codex gpt-6.2-astra medium".to_owned())
        );
        let own = TeamChoice { auto: None, ..kept };
        assert_eq!(seated(&own, &[grok], 6), own);
    }
}
