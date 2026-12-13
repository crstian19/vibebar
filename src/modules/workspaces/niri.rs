use super::{Commands, State, Workspace, WorkspaceTarget, focus, icon, ui};
use serde::Deserialize;
use std::io;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Event {
    workspaces_changed: Option<Changed>,
    workspace_activated: Option<Activated>,
}

#[derive(Deserialize)]
struct Changed {
    workspaces: Vec<NiriWorkspace>,
}

#[derive(Deserialize)]
struct NiriWorkspace {
    id: u64,
    idx: u64,
    name: Option<String>,
    is_focused: bool,
}

#[derive(Deserialize)]
struct Activated {
    id: u64,
    focused: bool,
}

pub(super) async fn connect_socket() -> Option<UnixStream> {
    UnixStream::connect(std::env::var_os("NIRI_SOCKET")?)
        .await
        .ok()
}

pub(super) async fn run(socket: UnixStream, commands: Commands, state: State) -> io::Result<()> {
    tokio::select! {
        result = read_events(socket, state) => result,
        _ = handle_commands(commands) => Ok(()),
    }
}

async fn read_events(socket: UnixStream, state: State) -> io::Result<()> {
    let mut events = BufReader::new(socket);
    events.get_mut().write_all(b"\"EventStream\"\n").await?;
    events.get_mut().shutdown().await?;
    // Keep the same buffered reader for the handshake and initial workspace snapshot.
    let mut line = String::new();
    while events.read_line(&mut line).await? != 0 {
        apply_event(&state, &line);
        line.clear();
    }
    Ok(())
}

async fn handle_commands(mut commands: Commands) {
    let mut connection = None;
    while let Some(WorkspaceTarget::NiriId(id)) = commands.recv().await {
        if connection.is_none() {
            connection = connect_socket().await.map(BufReader::new);
        }
        let Some(stream) = &mut connection else {
            continue;
        };
        let request = async {
            let action =
                serde_json::json!({"Action": {"FocusWorkspace": {"reference": {"Id": id}}}});
            stream
                .get_mut()
                .write_all(format!("{action}\n").as_bytes())
                .await?;
            stream.read_line(&mut String::new()).await
        };
        if !matches!(
            tokio::time::timeout(Duration::from_secs(2), request).await,
            Ok(Ok(1..))
        ) {
            connection = None;
        }
    }
}

fn apply_event(state: &State, line: &str) {
    // Serde skips unrelated window and urgency payloads without allocating a JSON tree.
    let Ok(event) = serde_json::from_str::<Event>(line) else {
        return;
    };
    if let Some(mut changed) = event.workspaces_changed {
        changed.workspaces.sort_by_key(|ws| ws.idx);
        ui::publish(
            state,
            changed
                .workspaces
                .into_iter()
                .map(|ws| Workspace {
                    target: WorkspaceTarget::NiriId(ws.id),
                    icon: icon(&ws.name.unwrap_or_else(|| ws.idx.to_string())),
                    focused: ws.is_focused,
                })
                .collect(),
        );
    } else if let Some(ws) = event.workspace_activated {
        focus(state, &WorkspaceTarget::NiriId(ws.id), ws.focused);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_snapshots_and_ignores_window_only_changes() {
        let (state, mut view) = tokio::sync::watch::channel(Vec::new());
        apply_event(
            &state,
            r#"{"WorkspacesChanged":{"workspaces":[{"id":81,"idx":2,"name":null,"is_focused":true},{"id":90,"idx":1,"name":"4","is_focused":false}]}}"#,
        );
        assert_eq!(view.borrow_and_update()[0].icon, icon("4"));
        apply_event(&state, r#"{"WindowsChanged":{"windows":[{}]}}"#);
        assert!(!view.has_changed().unwrap());
        apply_event(&state, r#"{"WorkspaceActivated":{"id":90,"focused":true}}"#);
        assert!(view.borrow()[0].focused);
        assert!(!view.borrow()[1].focused);
    }
}
