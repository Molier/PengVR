//! Pure per-hand ownership arbitration and dual-wield weapon ammo.
//!
//! Design source: GTAVXR (ideas and tuning numbers only, no code; it has no licence to reuse code under). One owner
//! per hand with a fixed priority order.
//!
//! One owner per hand: a fixed priority scale decides which subsystem (menu,
//! phone, holster wheel, physics grab, shoulder stock, pin, reload, weapon aim,
//! support hand, transfer) currently owns that hand's pose/input. Requests
//! never preempt a currently-held claim unless they outrank it on the fixed
//! scale, and existing holders win ties. This is idea-sourced (priority order
//! only) — the per-hand holster zone/span math lives beside this module in
//! `crate::interact`'s sibling `motion::holster`, not here.
//!
//! Dual wield: each hand carries its own [`WeaponAmmo`] (its own loaded
//! magazine and trigger), and a shared [`DualWieldAmmo`] reserve is the only
//! source for drawing a fresh magazine. Ammo is never duplicated across two
//! guns sharing one pool: a draw pulls only from the reserve, never from the
//! other hand's loaded rounds.
//!
//! No unsafe, no dependencies, no platform APIs.

/// Kinds of claims that can own a hand's pose/input, ordered lowest to highest
/// priority.
///
/// Ordering: derived from declaration order (`#[derive(Ord)]` compares
/// variants by their declaration position), which is exactly the fixed
/// priority scale: `Lost < Menu < Phone < HolsterWheel < Physics < Shoulder <
/// Pin < Reload < Weapon < Support < Transfer`. The derive is documented here
/// as the single source of the ordering — no explicit `Ord` impl is written,
/// so reordering variants would be caught by the exhaustive pairwise tests
/// below.
#[derive(Clone, Copy, Debug, Eq, PartialEq, PartialOrd, Ord)]
pub enum ClaimKind {
    /// Weapon lost/no claim (lowest: anything outranks it).
    Lost,
    /// Menu interaction.
    Menu,
    /// Phone held up.
    Phone,
    /// Holster wheel open (beside the per-hand `motion::holster` zone logic).
    HolsterWheel,
    /// Physics grab.
    Physics,
    /// Two-hand shoulder/stock pose.
    Shoulder,
    /// Magazine pin/seat.
    Pin,
    /// Reload interaction.
    Reload,
    /// Weapon aim/fire.
    Weapon,
    /// Support (off-hand) grip on a two-handed weapon.
    Support,
    /// Weapon hand-off/transfer between hands (highest).
    Transfer,
}

/// Per-hand ownership record: at most one claim kind owns the hand at a time.
///
/// Pure state machine — no panics on any input ordering.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub struct HandArbiter {
    current: Option<ClaimKind>,
}

impl HandArbiter {
    /// A hand with no owner.
    pub fn new() -> Self {
        Self { current: None }
    }

    /// Request that `kind` own this hand. Returns whether the request now owns
    /// the hand: granted if the hand is free, or if `kind` strictly outranks
    /// the current owner. A tie (equal to the current owner) is held by the
    /// existing holder — the holder keeps the hand and `false` is returned so
    /// the caller can tell whether it must (re)acquire state for the hand.
    pub fn request(&mut self, kind: ClaimKind) -> bool {
        match self.current {
            None => {
                self.current = Some(kind);
                true
            }
            Some(current) if kind > current => {
                self.current = Some(kind);
                true
            }
            Some(_) => false,
        }
    }

    /// Release the hand, but only if `kind` is the current holder. A release
    /// request from any other claim kind (including `Lost` when something
    /// else owns the hand) is ignored.
    pub fn release(&mut self, kind: ClaimKind) {
        if self.current == Some(kind) {
            self.current = None;
        }
    }

    /// The claim kind currently owning the hand, if any.
    pub fn owner(&self) -> Option<ClaimKind> {
        self.current
    }
}

/// One hand's weapon ammo: its own loaded magazine and capacity. Two of these
/// (one per hand) stay fully independent — see [`DualWieldAmmo`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub struct WeaponAmmo {
    /// Rounds currently in the hand's own magazine.
    pub loaded: u32,
    /// Magazine capacity; `loaded` never exceeds this.
    pub capacity: u32,
}

impl WeaponAmmo {
    /// A weapon with `loaded` rounds in a `capacity`-round magazine. `loaded`
    /// is clamped down to `capacity` so the invariant can never be broken.
    pub fn new(loaded: u32, capacity: u32) -> Self {
        Self {
            loaded: loaded.min(capacity),
            capacity,
        }
    }
}

/// The shared reserve behind two independent per-hand [`WeaponAmmo`]s.
///
/// Drawing a magazine for one hand pulls only from `reserve` — never from the
/// other hand's `loaded` rounds — so ammo is never duplicated across the two
/// guns sharing the pool.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub struct DualWieldAmmo {
    reserve: u32,
}

impl DualWieldAmmo {
    /// A pool with `reserve` rounds available for magazine draws.
    pub fn new(reserve: u32) -> Self {
        Self { reserve }
    }

    /// Rounds left in the shared reserve.
    pub fn reserve(&self) -> u32 {
        self.reserve
    }

    /// Draw a fresh magazine for `hand` from the shared reserve only.
    ///
    /// Returns the amount actually drawn: clamped down to the hand's free
    /// magazine space (`capacity - loaded`), to the available reserve, and to
    /// the request itself. Saturating arithmetic throughout: a `want` of
    /// `u32::MAX` (or any huge request) clamps instead of overflowing, and a
    /// zero request draws zero. The other hand's ammo is never touched.
    pub fn draw_from_reserve(&mut self, hand: &mut WeaponAmmo, want: u32) -> u32 {
        let free_space = hand.capacity.saturating_sub(hand.loaded);
        let drawn = want.min(free_space).min(self.reserve);
        hand.loaded = hand.loaded.saturating_add(drawn);
        self.reserve -= drawn;
        drawn
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every `ClaimKind` variant, in declaration (priority) order.
    const ALL: [ClaimKind; 11] = [
        ClaimKind::Lost,
        ClaimKind::Menu,
        ClaimKind::Phone,
        ClaimKind::HolsterWheel,
        ClaimKind::Physics,
        ClaimKind::Shoulder,
        ClaimKind::Pin,
        ClaimKind::Reload,
        ClaimKind::Weapon,
        ClaimKind::Support,
        ClaimKind::Transfer,
    ];

    #[test]
    fn owner_is_none_on_a_fresh_hand() {
        assert_eq!(HandArbiter::new().owner(), None);
    }

    #[test]
    fn any_request_grants_an_empty_hand() {
        for kind in ALL {
            let mut hand = HandArbiter::new();
            assert!(hand.request(kind));
            assert_eq!(hand.owner(), Some(kind));
        }
    }

    /// Exhaustive priority table: for every ordered pair of distinct kinds,
    /// the higher-ranked request preempts the lower-ranked holder, and the
    /// lower-ranked request is refused while the higher one holds the hand.
    #[test]
    fn priority_table_higher_outanks_lower_for_every_pair() {
        for a in ALL {
            for b in ALL {
                if a == b {
                    continue;
                }
                // a holds, b requests: b wins iff b > a.
                let mut hand = HandArbiter::new();
                assert!(hand.request(a));
                assert_eq!(hand.request(b), b > a, "{b:?} vs holder {a:?}");
                assert_eq!(
                    hand.owner(),
                    if b > a { Some(b) } else { Some(a) },
                    "{b:?} vs holder {a:?}"
                );
                // And the reverse order must agree on the final owner.
                let mut hand = HandArbiter::new();
                assert!(hand.request(b));
                assert_eq!(hand.request(a), a > b, "{a:?} vs holder {b:?}");
                assert_eq!(
                    hand.owner(),
                    if a > b { Some(a) } else { Some(b) },
                    "{a:?} vs holder {b:?}"
                );
            }
        }
    }

    /// Existing holder wins every tie: re-requesting the currently-held kind
    /// keeps the holder and reports no ownership change.
    #[test]
    fn existing_holder_wins_ties_for_every_kind() {
        for kind in ALL {
            let mut hand = HandArbiter::new();
            assert!(hand.request(kind));
            assert!(!hand.request(kind));
            assert_eq!(hand.owner(), Some(kind));
        }
    }

    #[test]
    fn lost_is_beaten_by_everything() {
        for kind in ALL {
            if kind == ClaimKind::Lost {
                continue;
            }
            let mut hand = HandArbiter::new();
            assert!(hand.request(ClaimKind::Lost));
            assert!(hand.request(kind));
            assert_eq!(hand.owner(), Some(kind));
        }
    }

    #[test]
    fn transfer_preempts_everything() {
        for kind in ALL {
            if kind == ClaimKind::Transfer {
                continue;
            }
            let mut hand = HandArbiter::new();
            assert!(hand.request(kind));
            assert!(hand.request(ClaimKind::Transfer));
            assert_eq!(hand.owner(), Some(ClaimKind::Transfer));
        }
    }

    /// Only the actual holder can release the hand; any other kind (lower,
    /// higher, or equal-but-absent) leaves the owner in place.
    #[test]
    fn release_only_by_the_actual_holder() {
        for holder in ALL {
            for wrong in ALL {
                if wrong == holder {
                    continue;
                }
                let mut hand = HandArbiter::new();
                assert!(hand.request(holder));
                hand.release(wrong);
                assert_eq!(
                    hand.owner(),
                    Some(holder),
                    "holder {holder:?}, wrong release {wrong:?}"
                );
            }
        }
    }

    #[test]
    fn holder_release_clears_the_hand() {
        for kind in ALL {
            let mut hand = HandArbiter::new();
            assert!(hand.request(kind));
            hand.release(kind);
            assert_eq!(hand.owner(), None);
            // And the freed hand accepts any new claim.
            for next in ALL {
                let mut hand = HandArbiter::new();
                assert!(hand.request(kind));
                hand.release(kind);
                assert!(hand.request(next));
                assert_eq!(hand.owner(), Some(next));
            }
        }
    }

    #[test]
    fn release_on_an_empty_hand_is_a_noop() {
        for kind in ALL {
            let mut hand = HandArbiter::new();
            hand.release(kind);
            assert_eq!(hand.owner(), None);
        }
    }

    /// A realistic preemption/relinquish sequence: weapon holds the hand, menu
    /// cannot steal it, transfer can, and once transfer releases, weapon can be
    /// re-requested.
    #[test]
    fn realistic_transfer_over_weapon_sequence() {
        let mut hand = HandArbiter::new();
        assert!(hand.request(ClaimKind::Weapon));
        assert!(!hand.request(ClaimKind::Menu));
        assert_eq!(hand.owner(), Some(ClaimKind::Weapon));
        assert!(hand.request(ClaimKind::Transfer));
        assert_eq!(hand.owner(), Some(ClaimKind::Transfer));
        hand.release(ClaimKind::Transfer);
        assert_eq!(hand.owner(), None);
        assert!(hand.request(ClaimKind::Weapon));
        assert_eq!(hand.owner(), Some(ClaimKind::Weapon));
    }

    #[test]
    fn weapon_ammo_new_clamps_loaded_to_capacity() {
        assert_eq!(
            WeaponAmmo::new(10, 12),
            WeaponAmmo {
                loaded: 10,
                capacity: 12
            }
        );
        assert_eq!(
            WeaponAmmo::new(30, 12),
            WeaponAmmo {
                loaded: 12,
                capacity: 12
            }
        );
        assert_eq!(
            WeaponAmmo::new(0, 0),
            WeaponAmmo {
                loaded: 0,
                capacity: 0
            }
        );
    }

    #[test]
    fn draw_fills_free_space_up_to_the_request() {
        let mut pool = DualWieldAmmo::new(100);
        let mut hand = WeaponAmmo::new(5, 12);
        assert_eq!(pool.draw_from_reserve(&mut hand, 4), 4);
        assert_eq!(hand.loaded, 9);
        assert_eq!(pool.reserve(), 96);
    }

    /// Over-capacity clamp: a draw larger than the free magazine space only
    /// takes what fits.
    #[test]
    fn draw_clamps_to_free_magazine_space() {
        let mut pool = DualWieldAmmo::new(100);
        let mut hand = WeaponAmmo::new(10, 12);
        assert_eq!(pool.draw_from_reserve(&mut hand, u32::MAX), 2);
        assert_eq!(hand.loaded, 12);
        assert_eq!(pool.reserve(), 98);
        // Full magazine: nothing more fits, even from a big reserve.
        assert_eq!(pool.draw_from_reserve(&mut hand, u32::MAX), 0);
        assert_eq!(hand.loaded, 12);
        assert_eq!(pool.reserve(), 98);
    }

    /// Reserve exhaustion: the draw stops at what the reserve actually has.
    #[test]
    fn draw_clamps_to_available_reserve() {
        let mut pool = DualWieldAmmo::new(7);
        let mut hand = WeaponAmmo::new(0, 30);
        assert_eq!(pool.draw_from_reserve(&mut hand, 20), 7);
        assert_eq!(hand.loaded, 7);
        assert_eq!(pool.reserve(), 0);
        assert_eq!(pool.draw_from_reserve(&mut hand, 1), 0);
        assert_eq!(hand.loaded, 7);
    }

    #[test]
    fn zero_draw_request_draws_zero() {
        let mut pool = DualWieldAmmo::new(50);
        let mut hand = WeaponAmmo::new(0, 12);
        assert_eq!(pool.draw_from_reserve(&mut hand, 0), 0);
        assert_eq!(hand.loaded, 0);
        assert_eq!(pool.reserve(), 50);
    }

    /// Overflow sanitize: an enormous request on an empty-capacity weapon (or
    /// any saturating edge) must not panic and must not corrupt state.
    #[test]
    fn saturating_edges_never_panic_or_overflow() {
        let mut pool = DualWieldAmmo::new(u32::MAX);
        let mut hand = WeaponAmmo::new(u32::MAX, u32::MAX);
        assert_eq!(pool.draw_from_reserve(&mut hand, u32::MAX), 0);
        assert_eq!(hand.loaded, u32::MAX);
        assert_eq!(pool.reserve(), u32::MAX);

        let mut pool = DualWieldAmmo::new(u32::MAX);
        let mut hand = WeaponAmmo::new(0, u32::MAX);
        assert_eq!(pool.draw_from_reserve(&mut hand, u32::MAX), u32::MAX);
        assert_eq!(hand.loaded, u32::MAX);
        assert_eq!(pool.reserve(), 0);
    }

    /// Dual wield: each hand's `WeaponAmmo` is fully independent — drawing a
    /// magazine for one hand must never touch the other hand's loaded rounds,
    /// and the shared reserve is the only thing that shrinks.
    #[test]
    fn per_hand_weapon_state_stays_independent() {
        let mut pool = DualWieldAmmo::new(40);
        let mut left = WeaponAmmo::new(12, 12);
        let mut right = WeaponAmmo::new(4, 12);

        assert_eq!(pool.draw_from_reserve(&mut right, 12), 8);
        assert_eq!(right.loaded, 12);
        // Left hand untouched by the right hand's draw.
        assert_eq!(left.loaded, 12);
        assert_eq!(pool.reserve(), 32);

        assert_eq!(pool.draw_from_reserve(&mut left, 5), 0);
        assert_eq!(left.loaded, 12);
        assert_eq!(right.loaded, 12);
        assert_eq!(pool.reserve(), 32);

        // Reload the right hand's own magazine via a fresh draw after firing.
        right.loaded = 2;
        assert_eq!(pool.draw_from_reserve(&mut right, 10), 10);
        assert_eq!(right.loaded, 12);
        assert_eq!(left.loaded, 12);
        assert_eq!(pool.reserve(), 22);
    }

    #[test]
    fn claim_kind_ordering_matches_the_documented_scale() {
        let mut sorted = ALL;
        sorted.sort();
        assert_eq!(sorted, ALL);
        assert!(ClaimKind::Lost < ClaimKind::Menu);
        assert!(ClaimKind::Menu < ClaimKind::Phone);
        assert!(ClaimKind::Phone < ClaimKind::HolsterWheel);
        assert!(ClaimKind::HolsterWheel < ClaimKind::Physics);
        assert!(ClaimKind::Physics < ClaimKind::Shoulder);
        assert!(ClaimKind::Shoulder < ClaimKind::Pin);
        assert!(ClaimKind::Pin < ClaimKind::Reload);
        assert!(ClaimKind::Reload < ClaimKind::Weapon);
        assert!(ClaimKind::Weapon < ClaimKind::Support);
        assert!(ClaimKind::Support < ClaimKind::Transfer);
    }
}
