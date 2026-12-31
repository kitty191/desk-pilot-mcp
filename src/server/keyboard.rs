use super::*;
use tokio::sync::{OwnedMutexGuard, oneshot};

pub(super) struct PreparedKeyboard {
    guard: OwnedMutexGuard<()>,
    target: Option<String>,
    window_title: Option<String>,
    original: Option<AppIdentity>,
    scroll_snapshot: Option<ScrollSnapshot>,
}

struct ScrollSnapshot {
    snapshot_id: String,
    app: AppIdentity,
    window_id: u32,
    bounds: Rect,
}

impl PreparedKeyboard {
    pub(super) fn bind_scroll(
        &mut self,
        snapshot_id: String,
        app_name: &str,
        pid: u32,
        window: &WindowSnapshotContext,
        point: Point,
    ) -> Result<(), ToolError> {
        let app = AppIdentity {
            name: app_name.to_owned(),
            pid,
            bundle_name: None,
            bundle_id: window.bundle_id.clone(),
        };
        if !self
            .target
            .as_deref()
            .is_some_and(|query| app.matches_query(query))
        {
            return Err(UiTreeError::TargetChanged(
                "The snapshot belongs to a different application.".into(),
            )
            .into());
        }
        let (Some(window_id), Some(bounds)) = (window.window_id, window.window_bounds) else {
            return Err(crate::platform::PlatformError::WindowNotConfirmed.into());
        };
        if !bounds.contains(point) {
            return Err(UiTreeError::TargetChanged(
                "The scroll point falls outside the captured window.".into(),
            )
            .into());
        }
        self.scroll_snapshot = Some(ScrollSnapshot {
            snapshot_id,
            app,
            window_id,
            bounds,
        });
        Ok(())
    }
}

impl DeskPilotServer {
    pub(super) async fn prepare_keyboard(
        &self,
        target: Option<&str>,
        window_title: Option<&str>,
    ) -> Result<PreparedKeyboard, ToolError> {
        let target = target.map(str::trim);
        if target == Some("") {
            return Err(ToolError::Invalid(
                "app_name must not be blank when specified".into(),
            ));
        }
        validate_window_title(target, window_title)
            .map_err(|message| ToolError::Invalid(message.into()))?;
        check_target_app_allowed(target, None, &self.config)?;
        // An untargeted call belongs to the app active before it queued for the writer lock.
        let original = if !self.config.dry_run && target.is_none() {
            let backend = self.backend.clone();
            Some(tokio::task::spawn_blocking(move || Self::active_app(backend.as_ref())).await??)
        } else {
            None
        };
        let guard = self.mutation_lock.clone().lock_owned().await;
        self.enforce_mutation_guardrails().await?;
        Ok(PreparedKeyboard {
            guard,
            original,
            target: target.map(str::to_owned),
            window_title: window_title.map(str::to_owned),
            scroll_snapshot: None,
        })
    }

    pub(super) async fn dispatch_keyboard<T: Send + 'static>(
        &self,
        prepared: PreparedKeyboard,
        send: impl FnOnce(&KeyboardInput<'_>) -> Result<T, ToolError> + Send + 'static,
    ) -> Result<(bool, T), ToolError> {
        let server = self.clone();
        let (cancel, receiver) = oneshot::channel::<()>();
        // Cancelling the request drops the receiver. The worker owns the writer lock
        // until cleanup finishes, even if the caller never awaits its result.
        let result = tokio::task::spawn_blocking(move || {
            let _guard = prepared.guard;
            let backend = server.backend.as_ref();
            backend.check_keyboard_access()?;
            let mut refocused = false;
            let expected = if let Some(snapshot) = &prepared.scroll_snapshot {
                let title = prepared
                    .window_title
                    .as_deref()
                    .ok_or(crate::platform::PlatformError::WindowNotConfirmed)?;
                let front = Self::active_app(backend)?;
                Self::check_cursor(backend, &server.config)?;
                check_active_app_allowed(
                    Some(&front.name),
                    front.bundle_id.as_deref(),
                    &server.config,
                )?;
                check_target_app_allowed(
                    Some(&snapshot.app.name),
                    snapshot.app.bundle_id.as_deref(),
                    &server.config,
                )?;
                server.check_scroll_snapshot(&snapshot.snapshot_id)?;
                if front.pid != snapshot.app.pid {
                    if cancel.is_closed() {
                        return Err(cancelled());
                    }
                    backend.restore_window(
                        snapshot.app.pid,
                        snapshot.app.bundle_id.as_deref(),
                        snapshot.window_id,
                        title,
                    )?;
                    server.record_mutation_committed(None);
                    refocused = true;
                }
                let front = Self::active_app(backend)?;
                if front.pid != snapshot.app.pid
                    || (snapshot.app.bundle_id.is_some()
                        && snapshot.app.bundle_id != front.bundle_id)
                {
                    return Err(crate::platform::PlatformError::WindowNotConfirmed.into());
                }
                front
            } else {
                match (prepared.target, prepared.original) {
                    (Some(name), _) => {
                        let front = Self::active_app(backend)?;
                        if front.matches_query(&name) || backend.is_target_frontmost(&name)? {
                            front
                        } else {
                            if prepared.window_title.is_some() {
                                return Err(
                                    crate::platform::PlatformError::WindowNotConfirmed.into()
                                );
                            }
                            Self::check_cursor(backend, &server.config)?;
                            check_active_app_allowed(
                                Some(&front.name),
                                front.bundle_id.as_deref(),
                                &server.config,
                            )?;
                            if cancel.is_closed() {
                                return Err(cancelled());
                            }
                            let app = backend.focus_app(&name, false)?;
                            server.record_mutation_committed(Some((app.pid, &app.name)));
                            refocused = true;
                            std::thread::sleep(Duration::from_millis(80));
                            app
                        }
                    }
                    (None, Some(app)) => app,
                    _ => return Err(ToolError::UnknownState("missing keyboard target".into())),
                }
            };
            let window = prepared
                .window_title
                .map(|title| {
                    backend
                        .focused_window(expected.pid, &title)
                        .map(|window| (title, window.window_id))
                })
                .transpose()?;
            let input = KeyboardInput {
                backend,
                expected,
                window,
                config: &server.config,
                cancel,
                scroll_snapshot: prepared.scroll_snapshot.as_ref(),
                server: &server,
            };
            input.check()?;
            server.record_mutation_committed(None);
            let result = send(&input);
            server.record_mutation_committed(None);
            result.map(|value| (refocused, value))
        })
        .await?;
        drop(receiver);
        result
    }

    fn check_scroll_snapshot(&self, snapshot_id: &str) -> Result<(), ToolError> {
        self.ui_cache
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .ensure_snapshot_current_at(snapshot_id, (self.clock)(), REF_CACHE_TTL)?;
        Ok(())
    }
}

fn cancelled() -> ToolError {
    ToolError::UnknownState("keyboard request cancelled".into())
}

pub(super) struct KeyboardInput<'a> {
    pub(super) backend: &'a dyn PlatformBackend,
    expected: AppIdentity,
    window: Option<(String, u32)>,
    config: &'a ServerConfig,
    cancel: oneshot::Sender<()>,
    scroll_snapshot: Option<&'a ScrollSnapshot>,
    server: &'a DeskPilotServer,
}

impl KeyboardInput<'_> {
    pub(super) fn check(&self) -> Result<Option<WindowInfo>, ToolError> {
        DeskPilotServer::check_cursor(self.backend, self.config)?;
        let app = DeskPilotServer::active_app(self.backend)?;
        check_active_app_allowed(Some(&app.name), app.bundle_id.as_deref(), self.config)?;
        if app != self.expected {
            return Err(UiTreeError::TargetChanged(
                "Keyboard focus changed. Check for partial input before continuing.".into(),
            )
            .into());
        }
        if self.cancel.is_closed() {
            return Err(cancelled());
        }
        if let Some((title, id)) = &self.window {
            let window = self.backend.focused_window(self.expected.pid, title)?;
            if window.window_id != *id
                || DeskPilotServer::active_app(self.backend)? != self.expected
            {
                return Err(crate::platform::PlatformError::WindowNotConfirmed.into());
            }
            return Ok(Some(window));
        }
        Ok(None)
    }

    pub(super) fn scroll(&self, point: Point, dx: i32, dy: i32) -> Result<(), ToolError> {
        self.check_scroll_target(point)?;
        let mut status = Ok(());
        self.backend.scroll(
            point,
            dx,
            dy,
            Some(&mut || {
                status = self.check_scroll_target(point).and_then(|()| {
                    let cursor = self.backend.get_cursor_position()?;
                    if (cursor.x - point.x).abs() > 1.0 || (cursor.y - point.y).abs() > 1.0 {
                        return Err(crate::platform::PlatformError::WindowNotConfirmed.into());
                    }
                    Ok(())
                });
                status.is_ok()
            }),
        )?;
        status
    }

    fn check_scroll_target(&self, point: Point) -> Result<(), ToolError> {
        let window = self
            .check()?
            .ok_or(crate::platform::PlatformError::WindowNotConfirmed)?;
        if let Some(snapshot) = self.scroll_snapshot {
            self.server.check_scroll_snapshot(&snapshot.snapshot_id)?;
            if window.window_id != snapshot.window_id
                || !rects_within_tolerance(window.bounds, snapshot.bounds, WINDOW_BOUNDS_TOLERANCE)
            {
                return Err(UiTreeError::TargetChanged(
                    "The scroll window moved, resized, or was replaced. Capture a fresh tree and scroll point.".into(),
                ).into());
            }
        }
        let top = self
            .backend
            .list_windows()?
            .into_iter()
            .find(|candidate| !candidate.is_minimized && candidate.bounds.contains(point));
        if !window.bounds.contains(point)
            || !top.is_some_and(|top| top.window_id == window.window_id && top.pid == window.pid)
        {
            return Err(crate::platform::PlatformError::WindowNotConfirmed.into());
        }
        Ok(())
    }

    pub(super) fn type_text(
        &self,
        text: &str,
        clipboard: bool,
        enter: bool,
    ) -> Result<bool, ToolError> {
        if !text.is_empty() {
            if clipboard {
                self.paste(text)?;
            } else {
                // Stop the backend iterator before the next event and preserve the
                // original error code for the caller, including cancellation.
                let mut status = Ok(());
                let mut chars = text.chars().take_while(|_| {
                    status = self.check().map(|_| ());
                    status.is_ok()
                });
                self.backend.type_text_direct(&mut chars)?;
                status?;
            }
        }
        if enter {
            std::thread::sleep(Duration::from_millis(20));
            let enter = normalize_hotkey(&["enter".to_string()])?;
            self.check()?;
            self.backend.press_hotkey(&enter)?;
        }
        Ok(clipboard && !text.is_empty())
    }

    fn paste(&self, text: &str) -> Result<(), ToolError> {
        let backup = self.backend.clipboard_get_text()?;
        self.check()?;
        if self.backend.clipboard_get_text()? != backup {
            return Err(ToolError::ClipboardChanged);
        }
        let mut clipboard = TemporaryClipboard {
            backend: self.backend,
            text,
            backup,
            armed: true,
        };
        let result = (|| -> Result<(), ToolError> {
            self.backend.clipboard_set_text(text)?;
            std::thread::sleep(Duration::from_millis(30));
            if self.backend.clipboard_get_text()?.as_deref() != Some(text) {
                return Err(ToolError::ClipboardChanged);
            }
            self.check()?;
            self.backend.press_hotkey(&self.backend.paste_shortcut())?;
            std::thread::sleep(Duration::from_millis(80));
            Ok(())
        })();
        clipboard.restore()?;
        result
    }
}

struct TemporaryClipboard<'a> {
    backend: &'a dyn PlatformBackend,
    text: &'a str,
    backup: Option<String>,
    armed: bool,
}

impl TemporaryClipboard<'_> {
    fn restore(&mut self) -> Result<(), ToolError> {
        self.armed = false;
        let current = self.backend.clipboard_get_text().map_err(|err| match err {
            crate::platform::PlatformError::ClipboardUnsupported => ToolError::ClipboardChanged,
            _ => ToolError::ClipboardRestore,
        })?;
        if current == self.backup {
            return Ok(());
        }
        if current.as_deref() != Some(self.text) {
            return Err(ToolError::ClipboardChanged);
        }
        match &self.backup {
            Some(text) => self.backend.clipboard_set_text(text),
            None => self.backend.clipboard_clear(),
        }
        .map_err(|_| ToolError::ClipboardRestore)?;
        if self
            .backend
            .clipboard_get_text()
            .map_err(|_| ToolError::ClipboardRestore)?
            != self.backup
        {
            return Err(ToolError::ClipboardRestore);
        }
        Ok(())
    }
}

impl Drop for TemporaryClipboard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.restore();
        }
    }
}
