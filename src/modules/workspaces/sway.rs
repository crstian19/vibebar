use super::{Commands, State, Workspace, WorkspaceTarget, focus, icon, ui};
use futures_util::StreamExt;
use swayipc_async::{Connection, Event, EventType, Fallible, WorkspaceChange};

pub(super) async fn run(mut commands: Commands, state: State) -> Fallible<()> {
    let mut events = Connection::new()
        .await?
        .subscribe([EventType::Workspace])
        .await?;
    let mut ipc = Connection::new().await?;
    refresh(&mut ipc, &state).await?;
    loop {
        tokio::select! {
            command = commands.recv() => {
                let Some(WorkspaceTarget::SwayName(name)) = command else { break };
                let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
                ipc.run_command(format!("workspace \"{escaped}\"")).await?;
            }
            event = events.next() => {
                let Some(event) = event else { break };
                let Event::Workspace(event) = event? else { continue };
                match event.change {
                    WorkspaceChange::Urgent => continue,
                    WorkspaceChange::Focus if let Some(name) = event.current.and_then(|w| w.name)
                        && focus(&state, &WorkspaceTarget::SwayName(name), true) => continue,
                    _ => refresh(&mut ipc, &state).await?,
                }
            }
        }
    }
    Ok(())
}

async fn refresh(ipc: &mut Connection, state: &State) -> Fallible<()> {
    let mut workspaces = ipc.get_workspaces().await?;
    workspaces.sort_by(|a, b| a.num.cmp(&b.num).then_with(|| a.name.cmp(&b.name)));
    ui::publish(
        state,
        workspaces
            .into_iter()
            .map(|ws| Workspace {
                icon: icon(&ws.name),
                target: WorkspaceTarget::SwayName(ws.name),
                focused: ws.focused,
            })
            .collect(),
    );
    Ok(())
}
