//! Private, bounded desktop outbox. Only journaled requests can be replayed.
use super::*;

#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Intent {
    scope: CommandScope,
    command: Command,
}

impl Session {
    fn intent(&self, control: bool) -> Result<(PathBuf, Option<Intent>), AppError> {
        let project = self.selected.ok_or(AppError::Stale)?;
        let lane = if control { "control" } else { "command" };
        let path = self
            .owner
            .root()
            .join(format!("window-{project}-{lane}.json"));
        let pending: Option<Intent> = receipts::read(&path, 128 * 1024)?;
        if pending
            .as_ref()
            .is_some_and(|item| item.scope.project != project)
        {
            return Err(AppError::Storage);
        }
        Ok((path, pending))
    }

    pub(super) fn pending_windows(&self) -> Result<Vec<CommandScope>, AppError> {
        let mut pending = Vec::new();
        if self.selected.is_some() {
            for lane in [false, true] {
                if let (_, Some(item)) = self.intent(lane)? {
                    pending.push(item.scope);
                }
            }
        }
        Ok(pending)
    }
}

impl Client {
    /// Persist the exact input before handing the window request to the executor.
    /// The window acknowledges only after receiving its result.
    pub async fn execute_window(
        &self,
        scope: CommandScope,
        command: Command,
    ) -> Result<Snapshot, AppError> {
        let command = self
            .blocking(move |state| {
                if state.selected != Some(scope.project) {
                    return Err(AppError::Stale);
                }
                let control = matches!(command, Command::Pause(_) | Command::CancelPlanner(..));
                let (path, pending) = state.intent(control)?;
                let item = Intent { scope, command };
                match pending {
                    Some(previous) if previous != item => return Err(AppError::Uncertain),
                    Some(_) => (),
                    None => {
                        if serde_json::to_vec(&item)
                            .map_err(|_| AppError::Storage)?
                            .len()
                            > 128 * 1024
                        {
                            return Err(AppError::Stale);
                        }
                        receipts::write(&path, &item)?;
                    }
                }
                Ok(item.command)
            })
            .await?;
        let result = self.execute_intent(scope, command).await;
        if matches!(
            result,
            Err(AppError::Stale | AppError::Unavailable | AppError::Git | AppError::Busy)
        ) {
            self.acknowledge_window(scope).await?;
        }
        result
    }

    /// Retire the exact reply after receipt. Other scopes retain their own intents.
    pub async fn acknowledge_window(&self, scope: CommandScope) -> Result<(), AppError> {
        self.blocking(move |state| {
            for lane in [false, true] {
                let (path, pending) = state.intent(lane)?;
                if pending.is_some_and(|item| item.scope == scope) {
                    std::fs::remove_file(path).map_err(|_| AppError::Uncertain)?;
                    #[cfg(unix)]
                    std::fs::File::open(state.owner.root())
                        .and_then(|dir| dir.sync_all())
                        .map_err(|_| AppError::Uncertain)?;
                    return Ok(());
                }
            }
            Err(AppError::Stale)
        })
        .await
    }

    /// Replay a lost reply using only the original durable scope and payload.
    /// An interrupted pre-dispatch write grants no new consent after restart.
    pub async fn recover_window(&self, scope: CommandScope) -> Result<Snapshot, AppError> {
        let command = self
            .blocking(move |state| {
                for lane in [false, true] {
                    if let (_, Some(item)) = state.intent(lane)?
                        && item.scope == scope
                    {
                        let Some(record) = state.store.project_request(scope.project, scope.key)?
                        else {
                            return Ok(None);
                        };
                        if record.scope() != Some(scope)
                            || !projects::repeats(&item.command, &record)
                        {
                            return Err(AppError::Stale);
                        }
                        return Ok(Some(item.command));
                    }
                }
                Err(AppError::Stale)
            })
            .await?;
        if let Some(command) = command {
            self.execute_intent(scope, command).await
        } else {
            self.acknowledge_window(scope).await?;
            Err(AppError::Stale)
        }
    }
}
