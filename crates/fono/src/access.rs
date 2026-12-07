// SPDX-License-Identifier: GPL-3.0-only
//! Who may make the assistant act.
//!
//! A press of the assistant key comes from whoever is at the keyboard. They
//! could open a terminal and do anything Fono can do, so checking their voice
//! would add refusals and no safety: the key may do everything.
//!
//! The wake word and network satellites open the microphone to the room.
//! There, what a request may do depends on who Fono heard: an enrolled voice
//! may do what the user ticked for it on the Speakers page, and every other
//! voice — including every voice while recognition is off — may do what the
//! "anyone" row allows. By default anyone may use tools and only an enrolled
//! voice may hand work to coding agents.
//!
//! A voice match is identification, not authentication: a recording can pass
//! it (see `docs/speakers.md`). It decides who may *start* something, never
//! anything a user could not undo.

use fono_core::{Config, Paths, SpeakerStore};

/// How the microphone was opened for a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// The assistant key, or the same request over Fono's local socket.
    Key,
    /// The wake word.
    WakeWord,
    /// A network voice satellite.
    Satellite,
}

/// Who a request came from, as far as Fono can tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub trigger: Trigger,
    /// The enrolled voice Fono recognised, when it recognised one.
    pub speaker: Option<String>,
}

impl Caller {
    /// Someone at the keyboard.
    #[must_use]
    pub const fn key() -> Self {
        Self { trigger: Trigger::Key, speaker: None }
    }
}

/// What a request wants to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    /// Use the assistant's tools: Home Assistant and other MCP servers.
    Tools,
    /// Hand work to a coding agent.
    Agents,
}

impl Power {
    const fn doing(self) -> &'static str {
        match self {
            Self::Tools => "use tools",
            Self::Agents => "hand work to coding agents",
        }
    }
}

/// Why `caller` may not do `power`, worded for the model to pass on, or
/// `None` when it may.
#[must_use]
pub fn refusal(cfg: &Config, paths: &Paths, caller: &Caller, power: Power) -> Option<String> {
    if caller.trigger == Trigger::Key {
        return None;
    }
    let enrolled = caller.speaker.as_deref().and_then(|name| {
        let store = SpeakerStore::open(&paths.speakers_db()).ok()?;
        store.access_of(name).ok().flatten().map(|a| (name, a))
    });
    let (allowed, who) = if let Some((name, a)) = enrolled {
        let allowed = match power {
            Power::Tools => a.tools,
            Power::Agents => a.agents,
        };
        (allowed, format!("{name} is not allowed to {} by voice", power.doing()))
    } else {
        let allowed = match power {
            Power::Tools => cfg.speaker.anyone_tools,
            Power::Agents => cfg.speaker.anyone_agents,
        };
        let voice = if cfg.speaker.enabled {
            "Fono did not recognise this voice"
        } else {
            "voice recognition is off, so Fono cannot tell who is speaking"
        };
        let only = format!("only a recognised voice may {} by voice", power.doing());
        (allowed, format!("{voice}, and {only}"))
    };
    (!allowed).then(|| {
        format!(
            "Not done: {who}. Tell the user this plainly in one sentence. They can press the \
             assistant key instead, or change who may do this on the Speakers page of Fono's \
             settings."
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, Paths, Config) {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::rooted_at(dir.path());
        let store = SpeakerStore::open(&paths.speakers_db()).unwrap();
        store.add_speaker("Bogdan").unwrap();
        let alice = store.add_speaker("Alice").unwrap();
        store.set_access(alice.id, None, Some(false)).unwrap();
        let mut cfg = Config::default();
        cfg.speaker.enabled = true;
        (dir, paths, cfg)
    }

    fn room(trigger: Trigger, speaker: Option<&str>) -> Caller {
        Caller { trigger, speaker: speaker.map(str::to_owned) }
    }

    #[test]
    fn the_key_may_do_everything_whatever_the_settings() {
        let (_d, paths, mut cfg) = setup();
        cfg.speaker.anyone_tools = false;
        for power in [Power::Tools, Power::Agents] {
            assert_eq!(refusal(&cfg, &paths, &Caller::key(), power), None);
        }
    }

    /// Every trigger that opens the microphone to the room, against every
    /// kind of voice, for both powers, with the default settings.
    #[test]
    fn the_room_gets_what_each_voice_was_given() {
        let (_d, paths, cfg) = setup();
        for trigger in [Trigger::WakeWord, Trigger::Satellite] {
            let cases = [
                (Some("Bogdan"), Power::Tools, true),
                (Some("Bogdan"), Power::Agents, true),
                (Some("Alice"), Power::Tools, true),
                (Some("Alice"), Power::Agents, false),
                // Recognised once, deleted since: an unknown voice now.
                (Some("Gone"), Power::Agents, false),
                (None, Power::Tools, true),
                (None, Power::Agents, false),
            ];
            for (speaker, power, allowed) in cases {
                let got = refusal(&cfg, &paths, &room(trigger, speaker), power);
                assert_eq!(got.is_none(), allowed, "{trigger:?} {speaker:?} {power:?}: {got:?}");
            }
        }
    }

    #[test]
    fn the_anyone_row_opens_and_closes_for_unknown_voices() {
        let (_d, paths, mut cfg) = setup();
        cfg.speaker.anyone_agents = true;
        cfg.speaker.anyone_tools = false;
        let nobody = room(Trigger::WakeWord, None);
        assert_eq!(refusal(&cfg, &paths, &nobody, Power::Agents), None);
        assert!(refusal(&cfg, &paths, &nobody, Power::Tools).is_some());
        // An enrolled voice keeps its own ticks.
        let alice = room(Trigger::WakeWord, Some("Alice"));
        assert!(refusal(&cfg, &paths, &alice, Power::Agents).is_some());
        assert_eq!(refusal(&cfg, &paths, &alice, Power::Tools), None);
    }

    #[test]
    fn the_refusal_says_why_in_words_the_user_can_act_on() {
        let (_d, paths, mut cfg) = setup();
        let alice = refusal(&cfg, &paths, &room(Trigger::WakeWord, Some("Alice")), Power::Agents);
        assert!(alice.unwrap().contains("Alice is not allowed to hand work to coding agents"));
        let unknown = refusal(&cfg, &paths, &room(Trigger::Satellite, None), Power::Agents);
        assert!(unknown.unwrap().contains("did not recognise this voice"));
        cfg.speaker.enabled = false;
        let off = refusal(&cfg, &paths, &room(Trigger::WakeWord, None), Power::Agents).unwrap();
        assert!(off.contains("voice recognition is off"), "{off}");
        assert!(off.contains("press the assistant key"), "{off}");
    }
}
