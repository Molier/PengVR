//! Session creation, the session-state machine, and reference spaces.
//!
//! The state machine is a plain enum-driven struct (`fn handle(&mut self, SessionState)
//! -> Action`) with no runtime dependency, so [`tests`] below run without any OpenXR
//! loader or runtime present.

use crate::error::XrError;

/// Mirrors `openxr::SessionState` (`XrSessionState`) one-to-one, kept as our own
/// type so the state machine and its tests have no OpenXR dependency at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionState {
    Unknown,
    Idle,
    Ready,
    Synchronized,
    Visible,
    Focused,
    Stopping,
    LossPending,
    Exiting,
}

impl From<openxr::SessionState> for SessionState {
    // `openxr::SessionState` (really `openxr::sys::SessionState`) is a C-style
    // newtype wrapping `i32`, not a Rust enum, so it cannot be matched with
    // patterns; compare by value instead.
    fn from(s: openxr::SessionState) -> Self {
        if s == openxr::SessionState::IDLE {
            Self::Idle
        } else if s == openxr::SessionState::READY {
            Self::Ready
        } else if s == openxr::SessionState::SYNCHRONIZED {
            Self::Synchronized
        } else if s == openxr::SessionState::VISIBLE {
            Self::Visible
        } else if s == openxr::SessionState::FOCUSED {
            Self::Focused
        } else if s == openxr::SessionState::STOPPING {
            Self::Stopping
        } else if s == openxr::SessionState::LOSS_PENDING {
            Self::LossPending
        } else if s == openxr::SessionState::EXITING {
            Self::Exiting
        } else {
            Self::Unknown
        }
    }
}

/// What [`SessionStateMachine::on_state_changed`] says the caller must do as a
/// direct, immediate consequence of the transition (distinct from "frames may now
/// be submitted", which is [`SessionStateMachine::should_render`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Do nothing beyond recording the new state.
    None,
    /// Call `xrBeginSession` now (the runtime moved IDLE/* -> READY).
    BeginSession,
    /// Call `xrEndSession` now (the runtime moved * -> STOPPING).
    EndSession,
    /// The frame loop and session must stop; `xrDestroySession`/`xrDestroyInstance`
    /// follow (the runtime moved to EXITING or LOSS_PENDING).
    Exit,
}

/// Drives the OpenXR session lifecycle purely off `XrEventDataSessionStateChanged`
/// events (`xrPollEvent`), exactly as every OpenXR sample's main loop does; see the
/// `openxr` crate's own `examples/vulkan.rs` `SessionStateChanged` arm, which this
/// mirrors in shape. No field here is an OpenXR handle, so tests do not need a
/// runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionStateMachine {
    state: SessionState,
    /// Set once `xrBeginSession` has actually been called, so a second READY
    /// event (should not happen, but costs nothing to guard) does not call it
    /// twice.
    running: bool,
}

impl Default for SessionStateMachine {
    fn default() -> Self {
        Self {
            state: SessionState::Unknown,
            running: false,
        }
    }
}

impl SessionStateMachine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn state(&self) -> SessionState {
        self.state
    }

    /// True once `xrBeginSession` has been called and no `EndSession`/`Exit`
    /// action has since told the caller to tear it down: the point at which
    /// `xrWaitFrame`/`xrBeginFrame`/`xrEndFrame` may be called.
    pub fn should_render(&self) -> bool {
        self.running
    }

    /// Feed one `XrEventDataSessionStateChanged::state` and get back what the
    /// caller must now do. Call sites: `xrCreateSession` leaves the session at
    /// `IDLE` without an event (handled by [`Self::new`] starting at `Unknown`,
    /// which treats the first `IDLE`/`READY` event the normal way).
    pub fn on_state_changed(&mut self, new_state: SessionState) -> Action {
        let action = match (self.state, new_state) {
            (_, SessionState::Ready) if !self.running => Action::BeginSession,
            (_, SessionState::Stopping) if self.running => Action::EndSession,
            (_, SessionState::Exiting | SessionState::LossPending) => Action::Exit,
            _ => Action::None,
        };
        self.state = new_state;
        match action {
            Action::BeginSession => self.running = true,
            Action::EndSession | Action::Exit => self.running = false,
            Action::None => {}
        }
        action
    }
}

/// `xrCreateSession` with the `XR_KHR_vulkan_enable2` graphics binding, plus the
/// frame-wait and frame-stream handles the runtime hands back with it.
pub fn create<G: openxr::Graphics>(
    instance: &openxr::Instance,
    system: openxr::SystemId,
    info: &G::SessionCreateInfo,
) -> Result<(openxr::Session<G>, openxr::FrameWaiter, openxr::FrameStream<G>), XrError> {
    // SAFETY: the caller's `info` (an `openxr::vulkan::SessionCreateInfo` for our
    // `G = Vulkan`) must describe a live Vulkan instance/device created through
    // `crate::vulkan::create_instance`/`create_device` on the same `instance`/
    // `system`, per the `XR_KHR_vulkan_enable2` pairing requirement; that
    // contract is documented on this function's callers.
    unsafe { instance.create_session::<G>(system, info) }.map_err(|r| XrError::from_call("xrCreateSession", r))
}

/// `xrCreateReferenceSpace`. `LOCAL` (head-relative at session start) is what
/// DESIGN.md's head-locked M1/M2 picture needs; `STAGE` is offered for the later
/// room-scale work.
pub fn create_reference_space<G>(
    session: &openxr::Session<G>,
    ty: openxr::ReferenceSpaceType,
) -> Result<openxr::Space, XrError> {
    session
        .create_reference_space(ty, openxr::Posef::IDENTITY)
        .map_err(|r| XrError::from_call("xrCreateReferenceSpace", r))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_unknown_and_not_rendering() {
        let sm = SessionStateMachine::new();
        assert_eq!(sm.state(), SessionState::Unknown);
        assert!(!sm.should_render());
    }

    #[test]
    fn ready_begins_the_session() {
        let mut sm = SessionStateMachine::new();
        assert_eq!(sm.on_state_changed(SessionState::Idle), Action::None);
        assert_eq!(sm.on_state_changed(SessionState::Ready), Action::BeginSession);
        assert!(sm.should_render());
        assert_eq!(sm.state(), SessionState::Ready);
    }

    #[test]
    fn repeated_events_do_not_double_begin_or_end() {
        let mut sm = SessionStateMachine::new();
        assert_eq!(sm.on_state_changed(SessionState::Ready), Action::BeginSession);
        assert_eq!(sm.on_state_changed(SessionState::Ready), Action::None);
        assert_eq!(sm.on_state_changed(SessionState::Stopping), Action::EndSession);
        assert_eq!(sm.on_state_changed(SessionState::Stopping), Action::None);
        assert_eq!(sm.on_state_changed(SessionState::Ready), Action::BeginSession);
    }

    #[test]
    fn normal_lifecycle_through_focused() {
        let mut sm = SessionStateMachine::new();
        for (next, want) in [
            (SessionState::Idle, Action::None),
            (SessionState::Ready, Action::BeginSession),
            (SessionState::Synchronized, Action::None),
            (SessionState::Visible, Action::None),
            (SessionState::Focused, Action::None),
        ] {
            assert_eq!(sm.on_state_changed(next), want);
        }
        assert!(sm.should_render());
        assert_eq!(sm.state(), SessionState::Focused);
    }

    #[test]
    fn stopping_ends_the_session_and_stops_rendering() {
        let mut sm = SessionStateMachine::new();
        sm.on_state_changed(SessionState::Ready);
        assert!(sm.should_render());
        assert_eq!(sm.on_state_changed(SessionState::Stopping), Action::EndSession);
        assert!(!sm.should_render());
    }

    #[test]
    fn exiting_tells_the_caller_to_exit() {
        let mut sm = SessionStateMachine::new();
        sm.on_state_changed(SessionState::Ready);
        assert_eq!(sm.on_state_changed(SessionState::Exiting), Action::Exit);
        assert!(!sm.should_render());
    }

    #[test]
    fn loss_pending_also_tells_the_caller_to_exit() {
        let mut sm = SessionStateMachine::new();
        sm.on_state_changed(SessionState::Ready);
        assert_eq!(sm.on_state_changed(SessionState::LossPending), Action::Exit);
        assert!(!sm.should_render());
    }

    #[test]
    fn unmapped_state_becomes_unknown() {
        assert_eq!(SessionState::from(openxr::SessionState::UNKNOWN), SessionState::Unknown);
        assert_eq!(SessionState::from(openxr::sys::SessionState::from_raw(99)), SessionState::Unknown);
    }
}
