//! `calagopus_server_power`: the wait loop, the state-change rule and the uptime fallback.

mod common;

use common::*;

use calagopus_manage_mcp::tools::{PowerAction, PowerArgs};

#[tokio::test]
async fn power_waits_until_the_server_reaches_the_expected_state() {
    let harness = Harness::start(&[], &["/"]).await;

    let result = harness
        .server
        .server_power(parameters(PowerArgs {
            server: None,
            action: PowerAction::Start,
            wait_seconds: Some(10),
        }))
        .await
        .unwrap();
    assert_ok(&result);

    let structured = structured_of(&result);
    assert_eq!(structured["action"], "start");
    assert_eq!(
        structured["settled"],
        true,
        "the wait loop should have observed the async transition:\n{}",
        text_of(&result)
    );
    assert_eq!(structured["state_after"], "running");
    assert_eq!(
        harness.state.power_actions.lock().unwrap().clone(),
        vec!["start".to_string()]
    );
}

#[tokio::test]
async fn power_reports_the_action_it_actually_sent() {
    let harness = Harness::start(&[], &["/"]).await;
    *harness.state.state.lock().unwrap() = "running".to_string();

    let result = harness
        .server
        .server_power(parameters(PowerArgs {
            server: None,
            action: PowerAction::Stop,
            wait_seconds: Some(10),
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert_eq!(structured_of(&result)["settled"], true);
    assert_eq!(
        harness.state.power_actions.lock().unwrap().clone(),
        vec!["stop".to_string()]
    );
}

/// `stop` is deliberately refused while the server is not running: a stop issued during
/// startup is discarded by some software (Velocity drops `exit`) and can leave the panel
/// reporting `stopping` forever. The refusal must happen before anything reaches the panel.
#[tokio::test]
async fn stop_is_refused_unless_the_server_is_running() {
    let harness = Harness::start(&[], &["/"]).await;
    *harness.state.state.lock().unwrap() = "starting".to_string();

    let result = harness
        .server
        .server_power(parameters(PowerArgs {
            server: None,
            action: PowerAction::Stop,
            wait_seconds: Some(10),
        }))
        .await
        .unwrap();

    assert_tool_error(&result, "only while the server is running");
    assert!(
        harness.state.power_actions.lock().unwrap().is_empty(),
        "no stop should have reached the panel"
    );
}

/// The same restriction applies to `restart`, which Calagopus implements as a stop.
#[tokio::test]
async fn restart_is_refused_unless_the_server_is_running() {
    let harness = Harness::start(&[], &["/"]).await;

    let result = harness
        .server
        .server_power(parameters(PowerArgs {
            server: None,
            action: PowerAction::Restart,
            wait_seconds: Some(10),
        }))
        .await
        .unwrap();

    assert_tool_error(&result, "only while the server is running");
    assert!(
        harness.state.power_actions.lock().unwrap().is_empty(),
        "no restart should have reached the panel"
    );
}

/// `kill` is the escape hatch and stays available in every state — including the `stopping`
/// state a stop that was ignored during startup leaves the panel in.
#[tokio::test]
async fn kill_is_allowed_while_the_server_is_not_running() {
    let harness = Harness::start(&[], &["/"]).await;
    *harness.state.state.lock().unwrap() = "stopping".to_string();

    let result = harness
        .server
        .server_power(parameters(PowerArgs {
            server: None,
            action: PowerAction::Kill,
            wait_seconds: Some(10),
        }))
        .await
        .unwrap();

    assert_ok(&result);
    assert_eq!(structured_of(&result)["settled"], true);
    assert_eq!(
        harness.state.power_actions.lock().unwrap().clone(),
        vec!["kill".to_string()]
    );
}

/// A restart begins and ends in `running`, so the tool must observe the state actually move
/// before it calls the restart done — otherwise the pre-restart process looks like success.
#[tokio::test]
async fn restart_settles_only_once_the_state_has_moved() {
    let harness = Harness::start(&[], &["/"]).await;
    *harness.state.state.lock().unwrap() = "running".to_string();

    let result = harness
        .server
        .server_power(parameters(PowerArgs {
            server: None,
            action: PowerAction::Restart,
            wait_seconds: Some(10),
        }))
        .await
        .unwrap();
    assert_ok(&result);

    let structured = structured_of(&result);
    assert_eq!(structured["state_before"], "running");
    assert_eq!(structured["state_after"], "running");
    assert_eq!(structured["settled"], true, "{}", text_of(&result));
    assert!(
        structured["waited_ms"].as_u64().unwrap() >= 1_500,
        "the restart must not settle on the stale pre-restart `running`:\n{}",
        text_of(&result)
    );
}

/// The panel accepts the restart but never updates the state. The wait must end at its
/// deadline with an honest "not confirmed", and must still return rather than stall.
#[tokio::test]
async fn a_restart_is_not_settled_when_the_panel_never_updates_the_state() {
    let harness = Harness::start(&[], &["/"]).await;
    *harness.state.state.lock().unwrap() = "running".to_string();
    *harness.state.power_stuck.lock().unwrap() = true;

    let result = harness
        .server
        .server_power(parameters(PowerArgs {
            server: None,
            action: PowerAction::Restart,
            wait_seconds: Some(2),
        }))
        .await
        .unwrap();
    assert_ok(&result);

    let structured = structured_of(&result);
    assert_eq!(structured["settled"], false, "{}", text_of(&result));
    assert_eq!(structured["state_after"], "running");
    assert!(
        text_of(&result).contains("reported neither"),
        "the note should name the panel as the reason:\n{}",
        text_of(&result)
    );
    assert!(
        structured["waited_ms"].as_u64().unwrap() < 10_000,
        "a stuck panel must not hold the call open:\n{}",
        text_of(&result)
    );
}

/// The restart comes back faster than the poll interval, so the state is never seen to
/// change. The reset uptime must still be enough to confirm it.
#[tokio::test]
async fn a_reset_uptime_confirms_a_restart_the_state_never_shows() {
    let harness = Harness::start(&[], &["/"]).await;
    *harness.state.state.lock().unwrap() = "running".to_string();
    *harness.state.fast_restart.lock().unwrap() = true;

    let result = harness
        .server
        .server_power(parameters(PowerArgs {
            server: None,
            action: PowerAction::Restart,
            wait_seconds: Some(10),
        }))
        .await
        .unwrap();
    assert_ok(&result);

    let structured = structured_of(&result);
    assert_eq!(structured["state_before"], "running");
    assert_eq!(structured["state_after"], "running");
    assert_eq!(
        structured["settled"],
        true,
        "the reset uptime alone should confirm the restart:\n{}",
        text_of(&result)
    );
}
