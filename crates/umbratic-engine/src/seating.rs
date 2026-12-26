//! Who sits on a seat the person has not chosen yet.
//!
//! A null lead sits on the marked default model (else `"default"`) at default effort of the first signed-in CLI in the
//! order Claude, Codex, Antigravity, Grok (Claude Code's default when none is signed in), whatever its limits say. A
//! null worker or reviewer sits where the lead does.
//!
//! OpenCode is never seated by default: its models are its maker's free hosted ones and whatever the person set up in
//! it, so it has no default of its own to sit on. A seat the person pins to it, and a direct chat with it, run on it
//! as any other.

use crate::model::ProviderId::{Antigravity, Claude, Codex, Grok};
use crate::model::{Model, ProviderId, Seat, Seating, TeamSetup, DEFAULT};

/// Order in which a null lead picks a signed-in CLI.
const ORDER: [ProviderId; 4] = [Claude, Codex, Antigravity, Grok];

/// A CLI that is signed in, with the models it lists.
#[derive(Clone, Copy)]
pub struct Connected<'a> {
    pub id: ProviderId,
    pub models: &'a [Model],
}

impl Connected<'_> {
    /// A seat on its own default model at its default effort.
    pub fn seat(&self) -> Seat {
        let model = self.models.iter().find(|model| model.default).map_or_else(|| DEFAULT.to_owned(), |model| model.id.clone());
        Seat { provider: self.id, model, effort: DEFAULT.to_owned(), fast: false }
    }
}

/// The team as it works now: each seat the person chose as they chose it, a null lead on the first signed-in CLI's
/// default (Claude Code's default when none is signed in), and each null worker or reviewer where the lead sits.
pub fn seated(setup: &TeamSetup, connected: &[Connected]) -> Seating {
    let unseated = || Seat { provider: Claude, model: DEFAULT.to_owned(), effort: DEFAULT.to_owned(), fast: false };
    let lead = setup.lead.clone().unwrap_or_else(|| {
        ORDER
            .iter()
            .find_map(|id| connected.iter().find(|on| on.id == *id))
            .map(|on| on.seat())
            .unwrap_or_else(unseated)
    });
    let workers: Vec<Seat> = setup.workers.iter().map(|worker| worker.clone().unwrap_or_else(|| lead.clone())).collect();
    let reviewer = setup.review.then(|| setup.reviewer.clone().unwrap_or_else(|| lead.clone()));
    Seating { lead, workers, reviewer, access: setup.access }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Access;

    /// Models by id, the one marked default when `default` names it.
    fn models(ids: &[&str], default: Option<&str>) -> Vec<Model> {
        let model = |id: &&str| Model {
            id: (*id).to_owned(),
            label: id.to_uppercase(),
            efforts: vec!["low".into(), "high".into()],
            context_window: None,
            fast: false,
            default: default == Some(*id),
            local: false,
        };
        ids.iter().map(model).collect()
    }

    /// What a seat is on, as "CLI model effort".
    fn on(seat: &Seat) -> String {
        format!("{} {} {}", seat.provider.as_str(), seat.model, seat.effort)
    }

    fn seats(team: &Seating) -> (String, Vec<String>, Option<String>) {
        (on(&team.lead), team.workers.iter().map(on).collect(), team.reviewer.as_ref().map(on))
    }

    #[test]
    fn null_seats_follow_order_and_lead() {
        let (claude, codex) = (models(&["a", "b"], Some("b")), models(&["c", "d"], None));
        let (agy, grok) = (models(&["e"], None), models(&["f", "g"], Some("f")));
        let all = [
            Connected { id: Grok, models: &grok },
            Connected { id: Antigravity, models: &agy },
            Connected { id: Codex, models: &codex },
            Connected { id: Claude, models: &claude },
        ];
        let unchosen = |workers: usize| TeamSetup { workers: vec![None; workers], ..TeamSetup::default() };

        // Lead picks the first signed-in CLI in order (Claude, Codex, Antigravity, Grok) on its marked default;
        // null workers and reviewer sit where the lead does.
        let team = seated(&unchosen(2), &all);
        assert_eq!(team.lead, Seat { provider: Claude, model: "b".into(), effort: DEFAULT.into(), fast: false });
        assert_eq!(seats(&team), ("claude b default".into(), vec!["claude b default".into(); 2], Some("claude b default".into())));
        assert_eq!(team.access, Access::Auto);

        // Without Claude, picks Codex (no marked default -> "default").
        let no_claude = [Connected { id: Grok, models: &grok }, Connected { id: Codex, models: &codex }, Connected { id: Antigravity, models: &agy }];
        let team = seated(&unchosen(1), &no_claude);
        assert_eq!(seats(&team), ("codex default default".into(), vec!["codex default default".into()], Some("codex default default".into())));

        // Without Claude or Codex, picks Antigravity.
        let agy_grok = [Connected { id: Grok, models: &grok }, Connected { id: Antigravity, models: &agy }];
        assert_eq!(on(&seated(&unchosen(1), &agy_grok).lead), "antigravity default default");

        // Only Grok signed in -> Grok's marked default.
        let only_grok = [Connected { id: Grok, models: &grok }];
        assert_eq!(on(&seated(&unchosen(1), &only_grok).lead), "grok f default");

        // With no CLI signed in, falls back to Claude Code's default.
        let team = seated(&unchosen(1), &[]);
        assert_eq!(seats(&team), ("claude default default".into(), vec!["claude default default".into()], Some("claude default default".into())));
    }

    #[test]
    fn opencode_is_never_default_seated() {
        let (open, codex) = (models(&["ollama/qwen3-coder"], None), models(&["c"], None));
        let only = [Connected { id: ProviderId::OpenCode, models: &open }];
        let unchosen = TeamSetup { workers: vec![None, None], review: true, ..TeamSetup::default() };
        let team = seated(&unchosen, &only);
        assert_eq!(seats(&team), ("claude default default".into(), vec!["claude default default".into(); 2], Some("claude default default".into())));

        let both = [only[0], Connected { id: Codex, models: &codex }];
        let team = seated(&unchosen, &both);
        assert_eq!(seats(&team), ("codex default default".into(), vec!["codex default default".into(); 2], Some("codex default default".into())));

        let pinned = Seat { provider: ProviderId::OpenCode, model: "ollama/qwen3-coder".into(), effort: DEFAULT.into(), fast: false };
        let team = seated(&TeamSetup { workers: vec![Some(pinned.clone())], ..TeamSetup::default() }, &both);
        assert_eq!(team.workers, vec![pinned]);
    }

    #[test]
    fn pinned_lead_is_inherited_by_null_workers_and_reviewer() {
        let claude = models(&["b"], Some("b"));
        let connected = [Connected { id: Claude, models: &claude }];
        let pinned_lead = Seat { provider: Codex, model: "c".into(), effort: "high".into(), fast: true };
        let pinned_worker = Seat { provider: Grok, model: "f".into(), effort: "low".into(), fast: false };
        let theirs = TeamSetup {
            lead: Some(pinned_lead.clone()),
            workers: vec![None, Some(pinned_worker.clone())],
            reviewer: None,
            review: true,
            access: Access::Read,
        };
        let team = seated(&theirs, &connected);
        assert_eq!(team.lead, pinned_lead);
        assert_eq!(team.workers, vec![pinned_lead.clone(), pinned_worker]);
        assert_eq!(team.reviewer, Some(pinned_lead));
        assert_eq!(team.access, Access::Read);
        assert_eq!(seated(&TeamSetup { review: false, ..theirs }, &connected).reviewer, None);
    }
}
