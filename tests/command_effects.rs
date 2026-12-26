//! Contract for the `commands` effect manifest/rendering.
//!
//! The manifest must distinguish pure info tools from generators, knowledge
//! writes, code writes, state writes, admin and meta commands. Mixed commands
//! are never presented as pure read-only; they must carry their default effect
//! and the flag/subcommand that changes it.

use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_gnawtreewriter");

fn commands_json() -> serde_json::Value {
    let out = Command::new(BIN)
        .args(["commands", "--json"])
        .output()
        .expect("commands --json should run");
    assert!(
        out.status.success(),
        "commands --json failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("commands --json must emit a JSON array")
}

fn valid_effect(effect: &str) -> bool {
    matches!(
        effect,
        "info" | "generator" | "knowledge-write" | "code-write" | "state-write" | "admin" | "meta"
    )
}

#[test]
fn every_command_has_an_effect_contract() {
    let commands = commands_json();
    let commands = commands.as_array().expect("commands manifest is an array");
    assert_eq!(
        commands.len(),
        73,
        "commands manifest should cover 73 commands"
    );

    for command in commands {
        let name = command["name"].as_str().unwrap_or_default();
        let effect = command["effect"].as_str().unwrap_or_default();
        assert!(
            valid_effect(effect),
            "{name}: invalid primary effect {effect:?}"
        );
        assert!(
            command["group"].is_string(),
            "{name}: missing rendering group"
        );
        assert!(
            command["default_effect"].is_string() || command["default_effect"].is_null(),
            "{name}: default_effect must be a string or explicit null"
        );

        let effects = command["effects"].as_array().unwrap_or_else(|| {
            panic!("{name}: effects must be an array");
        });
        assert!(!effects.is_empty(), "{name}: effects cannot be empty");
        assert!(
            effects
                .iter()
                .all(|effect| effect.as_str().is_some_and(valid_effect)),
            "{name}: invalid effect in {effects:?}"
        );
        assert!(
            effects
                .iter()
                .any(|effect| effect.as_str()
                    == Some(effect_name(effect.as_str().unwrap_or_default()))),
            "{name}: primary effect must appear in effects"
        );

        if effects.len() > 1 {
            let modes = command["modes"].as_array().unwrap_or_else(|| {
                panic!("{name}: mixed command must declare modes");
            });
            assert!(
                !modes.is_empty(),
                "{name}: mixed command with multiple effects must have modes"
            );
            for mode in modes {
                let mode_effect = mode["effect"].as_str().unwrap_or_default();
                assert!(
                    valid_effect(mode_effect),
                    "{name}: invalid mode effect {mode_effect:?}"
                );
            }
        }
    }
}

fn effect_name(effect: &str) -> &str {
    effect
}

#[test]
fn mixed_commands_carry_explicit_modes() {
    let commands = commands_json();
    let commands = commands.as_array().unwrap();
    let find = |name: &str| {
        commands
            .iter()
            .find(|c| c["name"] == name)
            .unwrap_or_else(|| panic!("missing command {name}"))
    };

    let lint = find("lint");
    assert_eq!(lint["group"], "mixed");
    assert_eq!(lint["effect"], "info");
    assert_eq!(lint["write"], true);
    let lint_modes = lint["modes"].as_array().unwrap();
    assert!(lint_modes
        .iter()
        .any(|m| m["when"] == "default" && m["effect"] == "info"));
    assert!(lint_modes
        .iter()
        .any(|m| m["when"] == "--fix" && m["effect"] == "code-write"));

    let code_index = find("code-index");
    assert_eq!(code_index["group"], "mixed");
    assert_eq!(code_index["effect"], "generator");
    let code_index_modes = code_index["modes"].as_array().unwrap();
    assert!(code_index_modes
        .iter()
        .any(|m| m["when"] == "default" && m["effect"] == "generator"));
    assert!(code_index_modes
        .iter()
        .any(|m| m["when"] == "--db" && m["effect"] == "knowledge-write"));
    assert!(code_index_modes
        .iter()
        .any(|m| m["when"] == "--install-hook" && m["effect"] == "admin"));

    let tag = find("tag");
    assert_eq!(tag["group"], "mixed");
    assert_eq!(tag["effect"], "state-write");
    assert_eq!(
        tag["default_effect"],
        serde_json::Value::Null,
        "tag requires a subcommand and has no default invocation"
    );
    let tag_modes = tag["modes"].as_array().unwrap();
    assert!(tag_modes
        .iter()
        .any(|m| m["when"] == "list" && m["effect"] == "info"));
    assert!(tag_modes
        .iter()
        .any(|m| m["when"] == "add" && m["effect"] == "state-write"));
}

#[test]
fn pure_info_commands_are_not_mixed_or_writes() {
    let commands = commands_json();
    let commands = commands.as_array().unwrap();
    for name in [
        "analyze",
        "list",
        "show",
        "skeleton",
        "search",
        "history",
        "doctor",
        "validate",
        "claims",
        "describe-queue",
        "claim-scan",
        "island-scan",
    ] {
        let command = commands
            .iter()
            .find(|c| c["name"] == name)
            .unwrap_or_else(|| panic!("missing command {name}"));
        assert_eq!(command["effect"], "info", "{name} should be pure info");
        assert_eq!(command["group"], "info", "{name} should render as info");
        assert_eq!(command["write"], false, "{name} should not be a write");
        assert_eq!(
            command["effects"].as_array().unwrap().len(),
            1,
            "{name} should not be mixed"
        );
    }
}

#[test]
fn human_output_separates_mixed_commands_from_pure_info() {
    let out = Command::new(BIN)
        .args(["commands"])
        .output()
        .expect("commands should run");
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);

    assert!(text.contains("🔍 Info / read-only:"));
    assert!(text.contains("🔀 Mixed —"));
    assert!(text.contains("default=<required>"));
    assert!(text.contains("lint"));
    assert!(text.contains("code-index"));
    assert!(text.contains("tag"));

    // The mixed heading must not promise a safe default while `tag` is in the
    // same group: tag requires a subcommand and therefore has no default.
    assert!(text.contains("🔀 Mixed — multiple effects; check default/modes"));
    assert!(!text.contains("🔀 Mixed — safe default, explicit effect"));
}
