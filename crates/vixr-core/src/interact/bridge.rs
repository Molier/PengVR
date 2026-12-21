//! Pure native-bridge safety gates, per-frame call budgeting, smoke-test
//! evaluation, and argument/result slot codecs.
//!
//! No platform APIs, no `unsafe`, and no title addresses live here — every
//! policy decision and ABI packing layout is host-tested on Linux.

use core::fmt;

use super::abi::{AbiError, ArgBuffer, EntityGuid128, RetBuffer, Vec3, vec3};
use super::vec3 as v3;

/// Default maximum native calls executed in a single simulation frame.
pub const DEFAULT_FRAME_BUDGET: u32 = 32;
/// Minimum allowed per-frame budget when overridden by environment.
pub const MIN_FRAME_BUDGET: u32 = 1;
/// Maximum allowed per-frame budget when overridden by environment.
pub const MAX_FRAME_BUDGET: u32 = 256;
/// Maximum coordinate discrepancy (millimetres) allowed for the read smoke
/// test to pass.
pub const SMOKE_MAX_COORD_DELTA_MM: f32 = 1.0;

/// Environment-derived configuration for the native call bridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BridgeGateConfig {
    /// Whether `VIXR_NATIVES=1` was explicitly requested.
    pub natives_enabled: bool,
    /// Whether `VIXR_NATIVES=0` was explicitly set (overrides smoke auto-enable).
    pub explicitly_disabled: bool,
    /// Whether `VIXR_NATIVES_WRITE=1` was requested.
    pub writes_requested: bool,
    /// Whether `VIXR_NATIVES_SMOKE=1` was requested.
    pub smoke_enabled: bool,
    /// Per-frame call budget (clamped to [`MIN_FRAME_BUDGET`]..=[`MAX_FRAME_BUDGET`]).
    pub max_calls_per_frame: u32,
}

impl Default for BridgeGateConfig {
    fn default() -> Self {
        Self {
            natives_enabled: false,
            explicitly_disabled: false,
            writes_requested: false,
            smoke_enabled: false,
            max_calls_per_frame: DEFAULT_FRAME_BUDGET,
        }
    }
}

impl BridgeGateConfig {
    /// Parse environment strings (`VIXR_NATIVES`, `VIXR_NATIVES_WRITE`,
    /// `VIXR_NATIVES_SMOKE`, `VIXR_NATIVES_BUDGET`) into a validated config.
    pub fn from_env_strs(
        natives: Option<&str>,
        writes: Option<&str>,
        smoke: Option<&str>,
        budget: Option<&str>,
    ) -> Self {
        let parse_flag = |s: Option<&str>| s.is_some_and(|v| v.trim() == "1");
        let explicitly_disabled = natives.is_some_and(|v| v.trim() == "0");
        let natives_enabled = parse_flag(natives);
        let smoke_enabled = parse_flag(smoke);
        let writes_requested = parse_flag(writes);
        let max_calls_per_frame = budget
            .and_then(|v| v.trim().parse::<u32>().ok())
            .map_or(DEFAULT_FRAME_BUDGET, |n| {
                n.clamp(MIN_FRAME_BUDGET, MAX_FRAME_BUDGET)
            });
        Self {
            natives_enabled,
            explicitly_disabled,
            writes_requested,
            smoke_enabled,
            max_calls_per_frame,
        }
    }

    /// True if the bridge should activate at startup (read-only mode or smoke).
    pub fn wants_bridge(&self) -> bool {
        !self.explicitly_disabled && (self.natives_enabled || self.smoke_enabled)
    }
}

/// Live safety-gate state of the bridge in the current session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BridgeGateState {
    /// All read-path prologues, anti-ICF hashes, and mutex RIP anchor matched.
    pub read_signatures_ok: bool,
    /// All write-path prologues and anti-ICF hashes matched.
    pub write_signatures_ok: bool,
    /// Read smoke test passed at least once in this session.
    pub read_smoke_passed: bool,
    /// A call exceeded the stall threshold, tripping the circuit breaker.
    pub deadlock_tripped: bool,
}

/// Why a native call was refused before invoking title code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BridgeRefusal {
    /// Bridge is disabled (`VIXR_NATIVES` not set).
    Disabled,
    /// Startup byte-signature or build-hash validation failed.
    SignatureMismatch,
    /// Write native called without `VIXR_NATIVES_WRITE=1`.
    WriteNotRequested,
    /// Write native called before the read smoke test passed this session.
    ReadSmokeNotPassed,
    /// Write native signatures failed validation at startup.
    WriteSignatureMismatch,
    /// Circuit breaker tripped after a suspected mutex deadlock/stall.
    DeadlockTripped,
    /// Reentrant call detected while already executing a native.
    ReentrantCall,
    /// Per-frame call budget exhausted for this simulation tick.
    FrameBudgetExhausted,
    /// Caller is not on the simulation main-thread hook.
    NotOnMainThread,
    /// Title is paused, in frontend, or has no local player.
    OutOfPlay,
    /// Command queue is full.
    QueueFull,
    /// Entity pointer or GUID failed safety checks.
    InvalidEntity,
    /// ABI marshalling or header validation failed.
    Abi(AbiError),
}

impl fmt::Display for BridgeRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disabled => write!(f, "native bridge disabled"),
            Self::SignatureMismatch => write!(f, "startup signature validation failed"),
            Self::WriteNotRequested => {
                write!(f, "write natives refused (set VIXR_NATIVES_WRITE=1)")
            }
            Self::ReadSmokeNotPassed => {
                write!(
                    f,
                    "write natives refused until read smoke test passes this session"
                )
            }
            Self::WriteSignatureMismatch => write!(f, "write native signatures failed validation"),
            Self::DeadlockTripped => write!(f, "native bridge halted after mutex stall/deadlock"),
            Self::ReentrantCall => write!(f, "reentrant native call blocked"),
            Self::FrameBudgetExhausted => write!(f, "per-frame native call budget exhausted"),
            Self::NotOnMainThread => write!(f, "native call must execute on main-thread hook"),
            Self::OutOfPlay => write!(f, "title is out of play"),
            Self::QueueFull => write!(f, "native command queue full"),
            Self::InvalidEntity => write!(f, "invalid entity pointer or GUID"),
            Self::Abi(e) => write!(f, "ABI error: {e}"),
        }
    }
}

impl std::error::Error for BridgeRefusal {}

impl From<AbiError> for BridgeRefusal {
    fn from(e: AbiError) -> Self {
        Self::Abi(e)
    }
}

impl BridgeGateState {
    /// Check whether a read-only native call is permitted right now.
    pub fn allow_read(&self, cfg: &BridgeGateConfig) -> Result<(), BridgeRefusal> {
        if !cfg.wants_bridge() {
            return Err(BridgeRefusal::Disabled);
        }
        if self.deadlock_tripped {
            return Err(BridgeRefusal::DeadlockTripped);
        }
        if !self.read_signatures_ok {
            return Err(BridgeRefusal::SignatureMismatch);
        }
        Ok(())
    }

    /// Check whether a mutating (write) native call is permitted right now.
    ///
    /// Requires `VIXR_NATIVES=1`, `VIXR_NATIVES_WRITE=1`, valid read+write
    /// signatures, no tripped deadlock breaker, AND a passing read smoke test
    /// in the current session.
    pub fn allow_write(&self, cfg: &BridgeGateConfig) -> Result<(), BridgeRefusal> {
        if cfg.explicitly_disabled || !cfg.natives_enabled {
            return Err(BridgeRefusal::Disabled);
        }
        if self.deadlock_tripped {
            return Err(BridgeRefusal::DeadlockTripped);
        }
        if !self.read_signatures_ok {
            return Err(BridgeRefusal::SignatureMismatch);
        }
        if !cfg.writes_requested {
            return Err(BridgeRefusal::WriteNotRequested);
        }
        if !self.write_signatures_ok {
            return Err(BridgeRefusal::WriteSignatureMismatch);
        }
        if !self.read_smoke_passed {
            return Err(BridgeRefusal::ReadSmokeNotPassed);
        }
        Ok(())
    }
}

/// Per-frame call budget tracker for the main-thread drain loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameBudget {
    limit: u32,
    used: u32,
}

impl FrameBudget {
    /// A fresh budget for one frame.
    pub fn new(limit: u32) -> Self {
        Self {
            limit: limit.clamp(MIN_FRAME_BUDGET, MAX_FRAME_BUDGET),
            used: 0,
        }
    }

    /// Consume one native call slot, or return `Err(FrameBudgetExhausted)`.
    pub fn try_consume(&mut self) -> Result<(), BridgeRefusal> {
        if self.used >= self.limit {
            return Err(BridgeRefusal::FrameBudgetExhausted);
        }
        self.used += 1;
        Ok(())
    }

    /// Calls consumed so far this frame.
    pub fn used(&self) -> u32 {
        self.used
    }

    /// Maximum calls permitted this frame.
    pub fn limit(&self) -> u32 {
        self.limit
    }

    /// Calls remaining this frame.
    pub fn remaining(&self) -> u32 {
        self.limit.saturating_sub(self.used)
    }
}

/// Measurements from one read-only smoke test pass on the local player.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SmokeSample {
    pub local_player_ptr: u64,
    pub player_guid: EntityGuid128,
    pub roundtrip_ptr: Option<u64>,
    pub guid_from_ptr: EntityGuid128,
    pub native_pos: [f32; 3],
    pub direct_pos: [f32; 3],
    pub native_fwd: [f32; 3],
    pub direct_fwd: [f32; 3],
    pub native_speed: f32,
    /// Raw script `GET_ENTITY_TYPE` return value (`1` = ped).
    pub native_entity_type: u32,
    /// `GET_WORLD_POSITION_OF_ENTITY_BONE(player, -1)` (entity root).
    pub native_bone_pos: [f32; 3],
}

/// Pass/fail verdict computed from a [`SmokeSample`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SmokeVerdict {
    pub guid_roundtrip_ok: bool,
    pub coord_delta_mm: f32,
    pub coords_ok: bool,
    pub fwd_dot: f32,
    pub forward_ok: bool,
    pub speed_ok: bool,
    pub entity_type_ok: bool,
    pub bone_delta_m: f32,
    pub bone_ok: bool,
    pub passed: bool,
}

impl SmokeSample {
    /// Evaluate all smoke-test acceptance checks against this sample.
    pub fn evaluate(&self) -> SmokeVerdict {
        let non_zero_guid = self.player_guid.words() != [0, 0];
        let guid_roundtrip_ok = non_zero_guid
            && self.local_player_ptr != 0
            && self.roundtrip_ptr == Some(self.local_player_ptr)
            && self.guid_from_ptr == self.player_guid;

        let coord_delta_m = if v3::is_finite(self.native_pos) && v3::is_finite(self.direct_pos) {
            v3::length(v3::sub(self.native_pos, self.direct_pos))
        } else {
            f32::NAN
        };
        let coord_delta_mm = coord_delta_m * 1000.0;
        let coords_ok = coord_delta_mm.is_finite() && coord_delta_mm < SMOKE_MAX_COORD_DELTA_MM;

        let nf_len = if v3::is_finite(self.native_fwd) {
            v3::length(self.native_fwd)
        } else {
            f32::NAN
        };
        let fwd_dot = if v3::is_finite(self.native_fwd) && v3::is_finite(self.direct_fwd) {
            v3::dot(self.native_fwd, self.direct_fwd)
        } else {
            f32::NAN
        };
        let forward_ok = nf_len.is_finite()
            && (0.95..=1.05).contains(&nf_len)
            && fwd_dot.is_finite()
            && fwd_dot > 0.99;

        let speed_ok = self.native_speed.is_finite() && self.native_speed >= 0.0;
        let entity_type_ok = self.native_entity_type == 1;

        let bone_delta_m = if v3::is_finite(self.native_bone_pos) && v3::is_finite(self.native_pos)
        {
            v3::length(v3::sub(self.native_bone_pos, self.native_pos))
        } else {
            f32::NAN
        };
        let bone_ok = bone_delta_m.is_finite() && bone_delta_m < 3.0;

        let passed =
            guid_roundtrip_ok && coords_ok && forward_ok && speed_ok && entity_type_ok && bone_ok;

        SmokeVerdict {
            guid_roundtrip_ok,
            coord_delta_mm,
            coords_ok,
            fwd_dot,
            forward_ok,
            speed_ok,
            entity_type_ok,
            bone_delta_m,
            bone_ok,
            passed,
        }
    }
}

// ---- Exact ABI argument packers & result decoders (verified against static disasm) ----

/// Pack `GET_PLAYER_PED(player_idx: i32) -> Guid16` (1 arg slot, 2 ret slots).
pub fn pack_get_player_ped(player_idx: i32) -> Result<ArgBuffer, AbiError> {
    let mut args = ArgBuffer::new();
    args.push_i32(player_idx)?;
    Ok(args)
}

/// Unpack a 2-slot `EntityGuid128` result.
pub fn unpack_guid(ret: &RetBuffer) -> Result<EntityGuid128, AbiError> {
    ret.read_guid(0)
}

/// Pack `GET_ENTITY_COORDS(entity: Guid16, alive: bool) -> Vec3` (3 arg slots, 2 ret slots).
pub fn pack_get_entity_coords(entity: EntityGuid128, alive: bool) -> Result<ArgBuffer, AbiError> {
    let mut args = ArgBuffer::new();
    args.push_guid(entity)?;
    args.push_bool(alive)?;
    Ok(args)
}

/// Unpack a 2-slot `Vec3` result as `[x, y, z]`.
pub fn unpack_vec3(ret: &RetBuffer) -> Result<[f32; 3], AbiError> {
    let v: Vec3 = ret.read_vec3(0)?;
    Ok([v[0], v[1], v[2]])
}

/// Pack single-GUID read natives: `GET_ENTITY_FORWARD_VECTOR`, `GET_ENTITY_SPEED`,
/// `GET_ENTITY_TYPE`, `ACTIVATE_PHYSICS` (2 arg slots).
pub fn pack_entity_only(entity: EntityGuid128) -> Result<ArgBuffer, AbiError> {
    let mut args = ArgBuffer::new();
    args.push_guid(entity)?;
    Ok(args)
}

/// Unpack a 1-slot `f32` result (`GET_ENTITY_SPEED`).
pub fn unpack_f32(ret: &RetBuffer) -> Result<f32, AbiError> {
    ret.read_f32(0)
}

/// Unpack a 1-slot `u32` result (`GET_ENTITY_TYPE`).
pub fn unpack_u32(ret: &RetBuffer) -> Result<u32, AbiError> {
    ret.read_u32(0)
}

/// Unpack a 1-slot `i32` result (`GET_ENTITY_BONE_INDEX_BY_NAME`).
pub fn unpack_i32(ret: &RetBuffer) -> Result<i32, AbiError> {
    ret.read_i32(0)
}

/// Pack `GET_ENTITY_BONE_INDEX_BY_NAME(entity: Guid16, bone_name_hash: u32) -> i32`
/// (3 arg slots, 1 ret slot).
pub fn pack_get_entity_bone_index(
    entity: EntityGuid128,
    bone_name_hash: u32,
) -> Result<ArgBuffer, AbiError> {
    let mut args = ArgBuffer::new();
    args.push_guid(entity)?;
    args.push_u32(bone_name_hash)?;
    Ok(args)
}

/// Pack `GET_WORLD_POSITION_OF_ENTITY_BONE(entity: Guid16, bone_index: i32) -> Vec3`
/// (3 arg slots, 2 ret slots).
pub fn pack_get_entity_bone_world_pos(
    entity: EntityGuid128,
    bone_index: i32,
) -> Result<ArgBuffer, AbiError> {
    let mut args = ArgBuffer::new();
    args.push_guid(entity)?;
    args.push_i32(bone_index)?;
    Ok(args)
}

/// Pack a world ray-test start call: `(start: Vec3, end: Vec3, flags: u32, ignore: Guid16, p7: u32) -> i32 handle`
/// (8 arg slots: start vec3 [0-1], end vec3 [2-3], flags [4], ignore guid [5-6], p7 [7]; 1 ret slot).
///
/// Slot layout from static analysis of the title's call, unverified on hardware. `p7` is an
/// unidentified trailing u32 argument; pass `0` unless a later live trace says otherwise.
pub fn pack_start_ray_test(
    start: Vec3,
    end: Vec3,
    flags: u32,
    ignore: EntityGuid128,
    p7: u32,
) -> Result<ArgBuffer, AbiError> {
    let mut args = ArgBuffer::new();
    args.push_vec3(start)?;
    args.push_vec3(end)?;
    args.push_u32(flags)?;
    args.push_guid(ignore)?;
    args.push_u32(p7)?;
    Ok(args)
}

/// Unpack a 1-slot `i32` ray-test handle.
pub fn unpack_ray_handle(ret: &RetBuffer) -> Result<i32, AbiError> {
    ret.read_i32(0)
}

/// Pack a world ray-test result poll call: `(handle: i32) -> (status, hit, end, normal, entity, material)`
/// (1 arg slot; up to 9 ret slots: status [0], hit [1], end vec3 [2-3], normal vec3 [4-5], entity guid [6-7],
/// material [8]).
///
/// Slot layout from the same static-analysis source as [`pack_start_ray_test`]; status polarity
/// (GTA V convention: `0` invalid, `1` pending, `2` ready) is assumed, not confirmed on this title.
pub fn pack_poll_ray_test(handle: i32) -> Result<ArgBuffer, AbiError> {
    let mut args = ArgBuffer::new();
    args.push_i32(handle)?;
    Ok(args)
}

/// A decoded ray-test poll result.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayTestResult {
    /// `0` invalid, `1` pending (not ready yet), `2` ready.
    pub status: i32,
    pub hit: bool,
    pub end: Vec3,
    pub normal: Vec3,
    pub entity: EntityGuid128,
}

/// `true` once a poll's `status` means the result fields are valid and final (GTA V convention).
pub fn ray_test_ready(status: i32) -> bool {
    status == 2
}

/// Unpack a ray-test poll result (status, hit, end vec3, normal vec3, entity guid; 7 ret slots used of the 9
/// reserved by [`pack_poll_ray_test`]'s callers — the trailing material slot is not decoded here).
pub fn unpack_ray_test_result(ret: &RetBuffer) -> Result<RayTestResult, AbiError> {
    Ok(RayTestResult {
        status: ret.read_i32(0)?,
        hit: ret.read_bool(1)?,
        end: ret.read_vec3(2)?,
        normal: ret.read_vec3(4)?,
        entity: ret.read_guid(6)?,
    })
}

/// Pack `SET_ENTITY_COORDS_NO_OFFSET` (8 arg slots, void):
/// `(Guid16, Vec3, f32 param4, bool param5, bool param6, f32 param7)`.
pub fn pack_set_entity_coords_no_offset(
    entity: EntityGuid128,
    pos: [f32; 3],
    param4: f32,
    alive: bool,
    dead_flag: bool,
    param7: f32,
) -> Result<ArgBuffer, AbiError> {
    let mut args = ArgBuffer::new();
    args.push_guid(entity)?;
    args.push_vec3(vec3(pos[0], pos[1], pos[2]))?;
    args.push_f32(param4)?;
    args.push_bool(alive)?;
    args.push_bool(dead_flag)?;
    args.push_f32(param7)?;
    Ok(args)
}

/// Pack `SET_ENTITY_ROTATION(entity: Guid16, euler: Vec3, rot_order: i32, p5: bool)`
/// (6 arg slots, void).
pub fn pack_set_entity_rotation(
    entity: EntityGuid128,
    euler_deg: [f32; 3],
    rot_order: i32,
    p5: bool,
) -> Result<ArgBuffer, AbiError> {
    let mut args = ArgBuffer::new();
    args.push_guid(entity)?;
    args.push_vec3(vec3(euler_deg[0], euler_deg[1], euler_deg[2]))?;
    args.push_i32(rot_order)?;
    args.push_bool(p5)?;
    Ok(args)
}

/// Pack `SET_ENTITY_VELOCITY(entity: Guid16, vel: Vec3)` (4 arg slots, void).
pub fn pack_set_entity_velocity(
    entity: EntityGuid128,
    vel: [f32; 3],
) -> Result<ArgBuffer, AbiError> {
    let mut args = ArgBuffer::new();
    args.push_guid(entity)?;
    args.push_vec3(vec3(vel[0], vel[1], vel[2]))?;
    Ok(args)
}

/// Pack `FREEZE_ENTITY_POSITION(entity: Guid16, freeze: bool)` (3 arg slots, void).
pub fn pack_freeze_entity_position(
    entity: EntityGuid128,
    freeze: bool,
) -> Result<ArgBuffer, AbiError> {
    let mut args = ArgBuffer::new();
    args.push_guid(entity)?;
    args.push_bool(freeze)?;
    Ok(args)
}

/// Pack `APPLY_FORCE_TO_ENTITY_CENTER_OF_MASS` (9 arg slots, void):
/// `(Guid16[0..2], force_type: u32[2], Vec3[3..5], unused_p5: u32[5], is_dir_rel: bool[6], is_force_rel: bool[7], high_force: bool[8])`.
pub fn pack_apply_force_com(
    entity: EntityGuid128,
    force_type: u32,
    force: [f32; 3],
    is_dir_rel: bool,
    is_force_rel: bool,
    high_force: bool,
) -> Result<ArgBuffer, AbiError> {
    let mut args = ArgBuffer::new();
    args.push_guid(entity)?;
    args.push_u32(force_type)?;
    args.push_vec3(vec3(force[0], force[1], force[2]))?;
    args.push_u32(0)?; // slot 5: skipped pad/bone slot in wrapper
    args.push_bool(is_dir_rel)?;
    args.push_bool(is_force_rel)?;
    args.push_bool(high_force)?;
    Ok(args)
}

/// Parameters for `ATTACH_ENTITY_TO_ENTITY` (14 arg slots, void).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AttachEntityArgs {
    pub child: EntityGuid128,
    pub parent: EntityGuid128,
    pub bone_index: i32,
    pub pos_offset: [f32; 3],
    pub rot_offset: [f32; 3],
    pub p9: bool,
    pub use_soft_pinning: bool,
    pub collision: bool,
    pub is_ped: bool,
    pub rot_order: i32,
}

/// Pack `ATTACH_ENTITY_TO_ENTITY` (14 arg slots, void).
pub fn pack_attach_entity_to_entity(p: AttachEntityArgs) -> Result<ArgBuffer, AbiError> {
    let mut args = ArgBuffer::new();
    args.push_guid(p.child)?;
    args.push_guid(p.parent)?;
    args.push_i32(p.bone_index)?;
    args.push_vec3(vec3(p.pos_offset[0], p.pos_offset[1], p.pos_offset[2]))?;
    args.push_vec3(vec3(p.rot_offset[0], p.rot_offset[1], p.rot_offset[2]))?;
    args.push_bool(p.p9)?;
    args.push_bool(p.use_soft_pinning)?;
    args.push_bool(p.collision)?;
    args.push_bool(p.is_ped)?;
    args.push_i32(p.rot_order)?;
    Ok(args)
}

/// Pack `DETACH_ENTITY(entity: Guid16, dynamic: bool, collision: bool)` (4 arg slots, void).
pub fn pack_detach_entity(
    entity: EntityGuid128,
    dynamic: bool,
    collision: bool,
) -> Result<ArgBuffer, AbiError> {
    let mut args = ArgBuffer::new();
    args.push_guid(entity)?;
    args.push_bool(dynamic)?;
    args.push_bool(collision)?;
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_GUID: EntityGuid128 =
        EntityGuid128([0x1122_3344_5566_7788, 0x99aa_bbcc_ddee_ff01]);
    const SAMPLE_GUID_2: EntityGuid128 =
        EntityGuid128([0x0102_0304_0506_0708, 0x1020_3040_5060_7080]);

    #[test]
    fn gate_default_is_off_for_reads_and_writes() {
        let cfg = BridgeGateConfig::default();
        let state = BridgeGateState {
            read_signatures_ok: true,
            write_signatures_ok: true,
            read_smoke_passed: true,
            deadlock_tripped: false,
        };
        assert!(!cfg.wants_bridge());
        assert_eq!(state.allow_read(&cfg), Err(BridgeRefusal::Disabled));
        assert_eq!(state.allow_write(&cfg), Err(BridgeRefusal::Disabled));
    }

    #[test]
    fn gate_smoke_auto_enables_read_only_unless_explicitly_disabled() {
        let cfg = BridgeGateConfig::from_env_strs(None, None, Some("1"), None);
        let state = BridgeGateState {
            read_signatures_ok: true,
            write_signatures_ok: true,
            read_smoke_passed: true,
            deadlock_tripped: false,
        };
        assert!(cfg.wants_bridge());
        assert_eq!(state.allow_read(&cfg), Ok(()));
        // Smoke alone never enables writes.
        assert_eq!(state.allow_write(&cfg), Err(BridgeRefusal::Disabled));

        // Explicit VIXR_NATIVES=0 overrides smoke.
        let off = BridgeGateConfig::from_env_strs(Some("0"), Some("1"), Some("1"), None);
        assert!(!off.wants_bridge());
        assert_eq!(state.allow_read(&off), Err(BridgeRefusal::Disabled));
        assert_eq!(state.allow_write(&off), Err(BridgeRefusal::Disabled));
    }

    #[test]
    fn gate_write_requires_both_env_flag_and_passing_smoke_test() {
        let cfg_ro = BridgeGateConfig::from_env_strs(Some("1"), None, Some("1"), None);
        let cfg_rw = BridgeGateConfig::from_env_strs(Some("1"), Some("1"), Some("1"), None);
        let mut state = BridgeGateState {
            read_signatures_ok: true,
            write_signatures_ok: true,
            read_smoke_passed: false,
            deadlock_tripped: false,
        };
        assert_eq!(state.allow_read(&cfg_ro), Ok(()));
        assert_eq!(
            state.allow_write(&cfg_ro),
            Err(BridgeRefusal::WriteNotRequested)
        );
        assert_eq!(
            state.allow_write(&cfg_rw),
            Err(BridgeRefusal::ReadSmokeNotPassed)
        );

        // Passing smoke unlocks writes ONLY when VIXR_NATIVES_WRITE=1.
        state.read_smoke_passed = true;
        assert_eq!(
            state.allow_write(&cfg_ro),
            Err(BridgeRefusal::WriteNotRequested)
        );
        assert_eq!(state.allow_write(&cfg_rw), Ok(()));

        // Bad write signatures refuse writes while keeping reads alive.
        state.write_signatures_ok = false;
        assert_eq!(state.allow_read(&cfg_rw), Ok(()));
        assert_eq!(
            state.allow_write(&cfg_rw),
            Err(BridgeRefusal::WriteSignatureMismatch)
        );

        // Deadlock breaker halts both reads and writes.
        state.write_signatures_ok = true;
        state.deadlock_tripped = true;
        assert_eq!(
            state.allow_read(&cfg_rw),
            Err(BridgeRefusal::DeadlockTripped)
        );
        assert_eq!(
            state.allow_write(&cfg_rw),
            Err(BridgeRefusal::DeadlockTripped)
        );
    }

    #[test]
    fn gate_refuses_reads_when_signatures_fail() {
        let cfg = BridgeGateConfig::from_env_strs(Some("1"), Some("1"), Some("1"), None);
        let state = BridgeGateState {
            read_signatures_ok: false,
            write_signatures_ok: true,
            read_smoke_passed: true,
            deadlock_tripped: false,
        };
        assert_eq!(
            state.allow_read(&cfg),
            Err(BridgeRefusal::SignatureMismatch)
        );
        assert_eq!(
            state.allow_write(&cfg),
            Err(BridgeRefusal::SignatureMismatch)
        );
    }

    #[test]
    fn frame_budget_enforces_limit_and_clamps_env() {
        let cfg_lo = BridgeGateConfig::from_env_strs(Some("1"), None, None, Some("0"));
        assert_eq!(cfg_lo.max_calls_per_frame, MIN_FRAME_BUDGET);
        let cfg_hi = BridgeGateConfig::from_env_strs(Some("1"), None, None, Some("9999"));
        assert_eq!(cfg_hi.max_calls_per_frame, MAX_FRAME_BUDGET);

        let mut b = FrameBudget::new(2);
        assert_eq!(b.remaining(), 2);
        assert_eq!(b.try_consume(), Ok(()));
        assert_eq!(b.try_consume(), Ok(()));
        assert_eq!(b.used(), 2);
        assert_eq!(b.remaining(), 0);
        assert_eq!(b.try_consume(), Err(BridgeRefusal::FrameBudgetExhausted));
    }

    #[test]
    fn smoke_evaluation_accepts_sub_millimetre_match_and_rejects_failures() {
        let good = SmokeSample {
            local_player_ptr: 0x2000_1000,
            player_guid: SAMPLE_GUID,
            roundtrip_ptr: Some(0x2000_1000),
            guid_from_ptr: SAMPLE_GUID,
            native_pos: [100.0, -64.5, 12.25],
            direct_pos: [100.0002, -64.5, 12.25],
            native_fwd: [0.0, 1.0, 0.0],
            direct_fwd: [0.001, 0.9999995, 0.0],
            native_speed: 0.0,
            native_entity_type: 1,
            native_bone_pos: [100.0, -64.5, 12.3],
        };
        let v = good.evaluate();
        assert!(v.passed, "{v:?}");
        assert!(v.coord_delta_mm < 1.0);

        // 2 mm error fails.
        let mut bad_pos = good;
        bad_pos.native_pos[0] += 0.002;
        assert!(!bad_pos.evaluate().passed);
        assert!(!bad_pos.evaluate().coords_ok);

        // Pointer mismatch fails roundtrip.
        let mut bad_ptr = good;
        bad_ptr.roundtrip_ptr = Some(0x2000_2000);
        assert!(!bad_ptr.evaluate().guid_roundtrip_ok);
        assert!(!bad_ptr.evaluate().passed);

        // Wrong entity type fails.
        let mut bad_ty = good;
        bad_ty.native_entity_type = 2;
        assert!(!bad_ty.evaluate().entity_type_ok);
        assert!(!bad_ty.evaluate().passed);

        // Non-finite values fail.
        let mut bad_nan = good;
        bad_nan.native_pos[2] = f32::NAN;
        assert!(!bad_nan.evaluate().passed);
    }

    #[test]
    fn read_native_packers_match_verified_slot_offsets() {
        let p = pack_get_player_ped(-1).unwrap();
        assert_eq!(p.used_slots(), 1);
        assert_eq!(p.as_bytes()[0], 0xff);
        assert_eq!(p.read_i32(0), Ok(-1));

        let c = pack_get_entity_coords(SAMPLE_GUID, true).unwrap();
        assert_eq!(c.used_slots(), 3);
        assert_eq!(c.read_guid(0), Ok(SAMPLE_GUID));
        assert_eq!(c.read_bool(2), Ok(true));

        let b = pack_get_entity_bone_world_pos(SAMPLE_GUID, -1).unwrap();
        assert_eq!(b.used_slots(), 3);
        assert_eq!(b.read_guid(0), Ok(SAMPLE_GUID));
        assert_eq!(b.read_i32(2), Ok(-1));

        let bi = pack_get_entity_bone_index(SAMPLE_GUID, 0xdead_beef).unwrap();
        assert_eq!(bi.used_slots(), 3);
        assert_eq!(bi.read_u32(2), Ok(0xdead_beef));
    }

    #[test]
    fn write_native_packers_match_verified_slot_offsets() {
        // SET_ENTITY_COORDS_NO_OFFSET: 8 slots (0x40 bytes)
        let sc =
            pack_set_entity_coords_no_offset(SAMPLE_GUID, [1.0, 2.0, 3.0], 0.5, true, false, 1.25)
                .unwrap();
        assert_eq!(sc.used_slots(), 8);
        assert_eq!(sc.read_guid(0), Ok(SAMPLE_GUID));
        assert_eq!(sc.read_vec3(2), Ok([1.0, 2.0, 3.0, 0.0]));
        assert_eq!(sc.read_f32(4), Ok(0.5));
        assert_eq!(sc.read_bool(5), Ok(true));
        assert_eq!(sc.read_bool(6), Ok(false));
        assert_eq!(sc.read_f32(7), Ok(1.25));

        // APPLY_FORCE_TO_ENTITY_CENTER_OF_MASS: 9 slots (0x48 bytes; slot 5 is 0 pad!)
        let af = pack_apply_force_com(SAMPLE_GUID, 1, [4.0, 5.0, 6.0], false, true, true).unwrap();
        assert_eq!(af.used_slots(), 9);
        assert_eq!(af.read_guid(0), Ok(SAMPLE_GUID));
        assert_eq!(af.read_u32(2), Ok(1));
        assert_eq!(af.read_vec3(3), Ok([4.0, 5.0, 6.0, 0.0]));
        assert_eq!(af.read_u32(5), Ok(0));
        assert_eq!(af.read_bool(6), Ok(false));
        assert_eq!(af.read_bool(7), Ok(true));
        assert_eq!(af.read_bool(8), Ok(true));

        // ATTACH_ENTITY_TO_ENTITY: 14 slots (0x70 bytes)
        let at = pack_attach_entity_to_entity(AttachEntityArgs {
            child: SAMPLE_GUID,
            parent: SAMPLE_GUID_2,
            bone_index: 42,
            pos_offset: [0.1, 0.2, 0.3],
            rot_offset: [10.0, 20.0, 30.0],
            p9: false,
            use_soft_pinning: true,
            collision: false,
            is_ped: true,
            rot_order: 2,
        })
        .unwrap();
        assert_eq!(at.used_slots(), 14);
        assert_eq!(at.read_guid(0), Ok(SAMPLE_GUID));
        assert_eq!(at.read_guid(2), Ok(SAMPLE_GUID_2));
        assert_eq!(at.read_i32(4), Ok(42));
        assert_eq!(at.read_vec3(5), Ok([0.1, 0.2, 0.3, 0.0]));
        assert_eq!(at.read_vec3(7), Ok([10.0, 20.0, 30.0, 0.0]));
        assert_eq!(at.read_bool(9), Ok(false));
        assert_eq!(at.read_bool(10), Ok(true));
        assert_eq!(at.read_bool(11), Ok(false));
        assert_eq!(at.read_bool(12), Ok(true));
        assert_eq!(at.read_i32(13), Ok(2));

        // DETACH_ENTITY: 4 slots
        let dt = pack_detach_entity(SAMPLE_GUID, true, false).unwrap();
        assert_eq!(dt.used_slots(), 4);
        assert_eq!(dt.read_bool(2), Ok(true));
        assert_eq!(dt.read_bool(3), Ok(false));
    }

    #[test]
    fn ray_test_start_packs_8_slots_in_order() {
        let start = [1.0, 2.0, 3.0, 0.0];
        let end = [4.0, 5.0, 6.0, 0.0];
        let args = pack_start_ray_test(start, end, 0x11, SAMPLE_GUID, 0).unwrap();
        assert_eq!(args.used_slots(), 8);
        assert_eq!(args.read_vec3(0), Ok(start));
        assert_eq!(args.read_vec3(2), Ok(end));
        assert_eq!(args.read_u32(4), Ok(0x11));
        assert_eq!(args.read_guid(5), Ok(SAMPLE_GUID));
        assert_eq!(args.read_u32(7), Ok(0));
    }

    #[test]
    fn ray_test_handle_and_result_round_trip() {
        let mut ret = RetBuffer::new();
        ret.push_i32(7).unwrap(); // handle (start call's return)
        assert_eq!(unpack_ray_handle(&ret), Ok(7));

        let mut ret2 = RetBuffer::new();
        ret2.push_i32(2).unwrap(); // status: ready
        ret2.push_bool(true).unwrap();
        ret2.push_vec3([1.0, 2.0, 3.0, 0.0]).unwrap();
        ret2.push_vec3([0.0, 1.0, 0.0, 0.0]).unwrap();
        ret2.push_guid(SAMPLE_GUID).unwrap();
        let r = unpack_ray_test_result(&ret2).unwrap();
        assert!(ray_test_ready(r.status));
        assert!(r.hit);
        assert_eq!(r.end, [1.0, 2.0, 3.0, 0.0]);
        assert_eq!(r.normal, [0.0, 1.0, 0.0, 0.0]);
        assert_eq!(r.entity, SAMPLE_GUID);
    }
}
