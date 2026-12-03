use super::*;
use crate::bottom_pane::ApplyPatchApprovalRequest;
use crate::bottom_pane::ExecApprovalRequest;
use crate::diff_model::FileChange;
use codex_app_server_protocol::CommandExecutionApprovalDecision;
use codex_protocol::ThreadId;
use codex_utils_absolute_path::AbsolutePathBuf;
use pretty_assertions::assert_eq;
use std::collections::HashMap;
use std::path::PathBuf;

fn exec_request(command: &[&str]) -> ApprovalRequest {
    ApprovalRequest::Exec(ExecApprovalRequest {
        kind: Default::default(),
        thread_id: ThreadId::new(),
        thread_label: None,
        id: "exec-1".to_string(),
        environment_id: None,
        command: command.iter().map(ToString::to_string).collect(),
        reason: None,
        available_decisions: vec![
            CommandExecutionApprovalDecision::Accept,
            CommandExecutionApprovalDecision::Cancel,
        ],
        network_approval_context: None,
        additional_permissions: None,
    })
}

fn patch_request(paths: &[&str]) -> ApprovalRequest {
    let cwd = AbsolutePathBuf::from_absolute_path(std::env::temp_dir()).expect("absolute temp dir");
    ApprovalRequest::ApplyPatch(ApplyPatchApprovalRequest {
        thread_id: ThreadId::new(),
        thread_label: None,
        id: "patch-1".to_string(),
        reason: None,
        cwd,
        changes: paths
            .iter()
            .map(|path| {
                (
                    PathBuf::from(path),
                    FileChange::Add {
                        content: "secret diff body\n".repeat(50),
                    },
                )
            })
            .collect::<HashMap<_, _>>(),
    })
}

#[test]
fn approve_phrases_map_to_approve_once() {
    for utterance in [
        "approve",
        "Approve.",
        "yes",
        "Yes!",
        "allow",
        "go ahead",
        "Yes, go ahead.",
        "okay, approve it please",
        "Approve’s",
    ] {
        let expected = (utterance != "Approve’s").then_some(VoiceApprovalIntent::Approve);
        assert_eq!(
            parse_voice_approval_intent(utterance),
            expected,
            "{utterance}"
        );
    }
}

#[test]
fn session_phrases_map_to_session_approval() {
    for utterance in [
        "approve for session",
        "Approve for this session.",
        "always allow",
        "Always allow it, please.",
    ] {
        assert_eq!(
            parse_voice_approval_intent(utterance),
            Some(VoiceApprovalIntent::ApproveForSession),
            "{utterance}"
        );
    }
}

#[test]
fn refusal_phrases_map_to_deny_or_abort() {
    for utterance in [
        "deny",
        "No.",
        "nope",
        "reject",
        "Decline it",
        "no, thank you",
    ] {
        assert_eq!(
            parse_voice_approval_intent(utterance),
            Some(VoiceApprovalIntent::Deny),
            "{utterance}"
        );
    }
    for utterance in ["stop", "Cancel.", "abort", "No, stop!"] {
        assert_eq!(
            parse_voice_approval_intent(utterance),
            Some(VoiceApprovalIntent::Abort),
            "{utterance}"
        );
    }
}

#[test]
fn confirm_phrases_are_only_explicit_confirmations() {
    for utterance in ["confirm", "Yes, confirm.", "Confirmed", "I confirm"] {
        assert_eq!(
            parse_voice_approval_intent(utterance),
            Some(VoiceApprovalIntent::Confirm),
            "{utterance}"
        );
    }
    // A bare "yes" is an approve intent, not a confirmation.
    assert_eq!(
        parse_voice_approval_intent("yes"),
        Some(VoiceApprovalIntent::Approve)
    );
}

#[test]
fn negated_or_hedged_phrases_are_ignored() {
    for utterance in [
        "don't approve",
        "Don’t approve it",
        "do not approve",
        "not yet",
        "never allow",
        "I can't confirm",
        "don't confirm",
        "wait, approve",
        "maybe approve",
        "approve if it is safe",
        "yes but not now",
    ] {
        assert_eq!(parse_voice_approval_intent(utterance), None, "{utterance}");
    }
}

#[test]
fn approval_words_inside_longer_requests_are_ignored() {
    for utterance in [
        "",
        "   ",
        "approve the migration and then run the full test suite",
        "can you explain what this command does",
        "yes and also update the readme",
        "approved changes look good to me overall",
        "go ahead and delete everything",
        "approval",
        "yesterday",
        "denying",
        "stopwatch",
    ] {
        assert_eq!(parse_voice_approval_intent(utterance), None, "{utterance}");
    }
}

#[test]
fn prompts_describe_commands_briefly() {
    let request = exec_request(&["bash", "-lc", "cargo test -p codex-tui"]);
    assert_eq!(
        approval_request_prompt(&request),
        "Codex wants to run cargo test -p codex-tui. Say approve or deny."
    );
    assert_eq!(
        approval_confirmation_prompt(&request, VoiceApprovalIntent::Approve),
        "Approve cargo test -p codex-tui? Say confirm."
    );
    assert_eq!(
        approval_confirmation_prompt(&request, VoiceApprovalIntent::ApproveForSession),
        "Approve cargo test -p codex-tui for this session? Say confirm."
    );
}

#[test]
fn long_commands_are_truncated_before_speaking() {
    let long = "python3 -c 'import os; [os.remove(p) for p in os.listdir(\".\")]' && echo done && echo again";
    let request = exec_request(&["bash", "-lc", long]);
    let prompt = approval_request_prompt(&request);
    assert!(
        prompt.split_whitespace().count() <= MAX_SPOKEN_WORDS,
        "{prompt}"
    );
    assert!(prompt.contains('…'), "{prompt}");
    assert!(!prompt.contains("echo again"), "{prompt}");

    let multiline = exec_request(&["bash", "-lc", "echo one\necho two\necho three"]);
    assert_eq!(
        approval_request_prompt(&multiline),
        "Codex wants to run echo one… Say approve or deny."
    );

    let leading_blank = exec_request(&["bash", "-lc", "\n  \ncargo build\ncargo test"]);
    assert_eq!(
        approval_request_prompt(&leading_blank),
        "Codex wants to run cargo build… Say approve or deny."
    );
    let empty = exec_request(&["bash", "-lc", "  \n"]);
    assert_eq!(
        approval_request_prompt(&empty),
        "Codex wants to run a command. Say approve or deny."
    );
    assert_eq!(
        approval_confirmation_prompt(&empty, VoiceApprovalIntent::Approve),
        "Approve a command? Say confirm."
    );
}

#[test]
fn patch_prompts_count_files_and_never_read_diffs() {
    let many = patch_request(&["/tmp/a.rs", "/tmp/b.rs", "/tmp/c.rs"]);
    assert_eq!(
        approval_request_prompt(&many),
        "Codex wants to edit 3 files. Say approve or deny."
    );
    let one = patch_request(&["/tmp/src/main.rs"]);
    let prompt = approval_request_prompt(&one);
    assert_eq!(prompt, "Codex wants to edit main.rs. Say approve or deny.");
    assert!(!prompt.contains("secret diff body"));
    assert_eq!(
        approval_confirmation_prompt(&many, VoiceApprovalIntent::Approve),
        "Approve edits to 3 files? Say confirm."
    );
}

#[test]
fn turn_errors_are_summarized_in_one_short_sentence() {
    assert_eq!(
        turn_error_speech("stream disconnected before completion. Retry later.\nraw details"),
        "Codex hit an error: stream disconnected before completion."
    );
    assert_eq!(turn_error_speech("  \n"), "Codex hit an error.");
    assert_eq!(
        turn_error_speech("model gpt-5.1-codex not found. Check config.toml."),
        "Codex hit an error: model gpt-5.1-codex not found."
    );
    assert_eq!(
        turn_error_speech("request to https://api.example.com/v1/responses failed"),
        "Codex hit an error: request to https://api.example.com/v1/responses failed."
    );
    assert_eq!(
        turn_error_speech("could not read ~/.codex/config.toml"),
        "Codex hit an error: could not read ~/.codex/config.toml."
    );
    assert_eq!(
        turn_error_speech("Quota exceeded! Try again tomorrow."),
        "Codex hit an error: Quota exceeded."
    );
    let long = "word ".repeat(80);
    let spoken = turn_error_speech(&long);
    assert!(
        spoken.split_whitespace().count() <= MAX_SPOKEN_WORDS,
        "{spoken}"
    );
}

#[test]
fn limit_words_marks_truncation() {
    assert_eq!(limit_words("a b c", 3), "a b c");
    assert_eq!(limit_words("a  b c d", 2), "a b…");
}

fn permission_options() -> Vec<VoiceApprovalOption> {
    [
        ("Yes, grant these permissions for this turn", 'y', true),
        (
            "Yes, grant for this turn with strict auto review",
            'r',
            true,
        ),
        ("Yes, grant these permissions for this session", 'a', true),
        ("No, continue without permissions", 'd', false),
    ]
    .into_iter()
    .map(|(label, key, approves)| VoiceApprovalOption {
        label: label.to_string(),
        keys: vec![key],
        approves,
    })
    .collect()
}

#[test]
fn options_are_chosen_by_number_letter_or_label() {
    let options = permission_options();
    for (utterance, expected) in [
        ("option d", 3),
        ("Option D.", 3),
        ("D.", 3),
        ("d", 3),
        ("4", 3),
        ("Option 4.", 3),
        ("option four", 3),
        ("Option for.", 3),
        ("number 4", 3),
        ("option number 4", 3),
        ("The fourth one.", 3),
        ("fourth option", 3),
        ("4th", 3),
        ("the last option", 3),
        ("Continue without permissions.", 3),
        ("No, continue without permission.", 3),
        ("no continue without permissions please", 3),
        ("Okay, I'll go with option 2.", 1),
        ("strict auto review", 1),
        ("option r", 1),
        ("Option are.", 1),
        ("option a", 2),
        ("grant these permissions for this session", 2),
        ("One.", 0),
        ("y", 0),
        ("Yes, grant these permissions for this turn.", 0),
    ] {
        assert_eq!(
            parse_voice_approval_option(utterance, &options),
            Some(expected),
            "{utterance}"
        );
    }
}

#[test]
fn other_speech_names_no_option() {
    let options = permission_options();
    for utterance in [
        "",
        "no",
        "yes",
        "approve",
        "confirm",
        "deny",
        "option 7",
        "option z",
        "seven",
        // Two options say this.
        "for this turn",
        "don't continue without permissions",
        "continue",
        "I think we should continue without permissions for this turn and then ask again later",
        "4 files changed",
    ] {
        assert_eq!(
            parse_voice_approval_option(utterance, &options),
            None,
            "{utterance}"
        );
    }
    assert_eq!(parse_voice_approval_option("option d", &[]), None);
}

#[test]
fn option_phrases_name_the_number_and_label() {
    let options = permission_options();
    assert_eq!(
        approval_option_phrase(3, &options[3]),
        "Option 4, No, continue without permissions"
    );
    assert_eq!(
        approval_option_confirmation_prompt(1, &options[1]),
        "Option 2, Yes, grant for this turn with strict auto review? Say confirm."
    );
}

#[test]
fn error_speech_names_the_agent_and_never_reads_diagnostics() {
    assert_eq!(
        turn_error_speech_for(
            "Claude Code",
            "[ede_diagnostic] result_type=user last_content_type=n/a stop_reason=tool_use"
        ),
        "Claude Code hit an error."
    );
    assert_eq!(
        turn_error_speech_for("Claude Code", "[api] Overloaded. Try again later."),
        "Claude Code hit an error: Overloaded."
    );
    assert_eq!(
        turn_error_speech_for(
            "Codex",
            "stream disconnected before completion. Retry later."
        ),
        "Codex hit an error: stream disconnected before completion."
    );
}
