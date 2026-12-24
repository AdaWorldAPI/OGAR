//! The muscles behind a face: which of them contract for each of the 52
//! blendshape channels of a face landmarker.
//!
//! ```text
//! row      = position in the table        one bit of a u64
//! fma_id   = PAIRS[row / 2] + (row & 1)   FMA numbers left right after right
//! channel -> mask of rows                 which muscles take part
//! ```
//!
//! A mask says that a muscle takes part. It does not say how strongly, and no
//! measurement of a face can: a channel is a visible shape, not a force.
//!
//! # Sources
//!
//! - **FMA ids:** the FMA table that ships with BodyParts3D.
//! - **Channel to action unit:** ten raters, at least six of them agreeing;
//!   Turrisi et al. 2026, doi:10.1016/j.chbr.2026.101125, figure 4.
//! - **Action unit to muscle:** the muscular basis given by the Facial Action
//!   Coding System, and M. Ozel's "ARKit to FACS" sheet (2026-02-19), which
//!   names the muscles per channel.
//!
//! # What is left open
//!
//! - **No muscle:** `_neutral` (0) is no movement. The sources disagree about
//!   `mouthLeft` (33), `mouthRight` (39) and `mouthShrugUpper` (43).
//! - **Disputed:** some lists let platysma take part in `mouthStretch` (46, 47),
//!   others give that to risorius alone and platysma to tightening the neck. It
//!   keeps its row and has no channel.
//! - **One source only:** `cheekPuff` (6), `mouthClose` (27) and the jaw going
//!   forward or sideways (23, 24, 26). For sideways it names no side, so both
//!   sides take part.
//! - **Relaxing is not in the mask.** A lid also closes because its levator lets
//!   go, and a slightly open jaw can hang without any muscle pulling it.
//! - **Not visible here:** muscles without a channel of their own, such as
//!   zygomaticus minor, levator anguli oris and nasalis.

/// Blendshape channels of a face landmarker, in its output order.
pub const CHANNELS: usize = 52;

/// The right one of each pair. The left one has the next number.
const PAIRS: [u32; 31] = [
    46759, // frontalis
    46796, // corrugator supercilii
    46799, // depressor supercilii
    55610, // procerus
    46782, // orbicularis oculi, orbital part
    46785, // orbicularis oculi, palpebral part
    46803, // levator labii superioris alaeque nasi
    46806, // levator labii superioris
    46812, // zygomaticus major
    46835, // buccinator
    46839, // risorius
    45739, // platysma
    46829, // depressor anguli oris
    46817, // depressor labii inferioris
    46826, // mentalis
    49102, // incisivus labii superioris
    49104, // incisivus labii inferioris
    49048, // levator palpebrae superioris
    49044, // superior rectus
    49046, // inferior rectus
    49054, // lateral rectus
    49056, // medial rectus
    49052, // superior oblique
    49050, // inferior oblique
    48997, // masseter
    49007, // temporalis
    49016, // lateral pterygoid
    49012, // medial pterygoid
    46304, // digastric, anterior belly
    46326, // geniohyoid
    46321, // mylohyoid
];

/// Orbicularis oris, the only one without a side. It has the last row.
const ORBICULARIS_ORIS: u32 = 46841;

/// Number of muscles, one row each.
pub const MUSCLES: usize = PAIRS.len() * 2 + 1;

/// A muscle by its row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Muscle(u8);

impl Muscle {
    /// The muscle at this row; `None` beyond the table.
    #[must_use]
    pub const fn at(row: usize) -> Option<Self> {
        if row < MUSCLES {
            Some(Self(row as u8))
        } else {
            None
        }
    }

    /// The muscle with this FMA number.
    #[must_use]
    pub fn of(fma_id: u32) -> Option<Self> {
        (0..MUSCLES)
            .filter_map(Self::at)
            .find(|m| m.fma_id() == fma_id)
    }

    /// Its row, which is its bit in a mask.
    #[must_use]
    pub const fn row(self) -> usize {
        self.0 as usize
    }

    /// Its FMA number.
    #[must_use]
    pub const fn fma_id(self) -> u32 {
        let row = self.row();
        if row == MUSCLES - 1 {
            ORBICULARIS_ORIS
        } else {
            PAIRS[row / 2] + (row & 1) as u32
        }
    }
}

const ORIS: u64 = 1 << (MUSCLES - 1);

/// Which sides of a pair.
#[derive(Clone, Copy)]
enum Side {
    Right = 0b01,
    Left = 0b10,
    Both = 0b11,
}

/// The rows of these pairs on these sides.
const fn rows(side: Side, right_ids: &[u32]) -> u64 {
    let (mut mask, mut i) = (0, 0);
    while i < right_ids.len() {
        let mut pair = 0;
        // Leaves the table, and so does not compile, if the number is not in it.
        while PAIRS[pair] != right_ids[i] {
            pair += 1;
        }
        mask |= (side as u64) << (2 * pair);
        i += 1;
    }
    mask
}

/// The muscles that contract for each channel, one bit per row.
const CONTRACT: [u64; CHANNELS] = {
    use Side::{Both, Left, Right};
    const BROW_DOWN: &[u32] = &[46796, 46799, 55610];
    const LOOK_DOWN: &[u32] = &[49046, 49052];
    const LOOK_UP: &[u32] = &[49044, 49050];
    const JAW_ASIDE: u64 = rows(Both, &[49016, 49012, 49007]);
    [
        0,                                         // _neutral
        rows(Left, BROW_DOWN),                     // browDownLeft
        rows(Right, BROW_DOWN),                    // browDownRight
        rows(Both, &[46759]),                      // browInnerUp
        rows(Left, &[46759]),                      // browOuterUpLeft
        rows(Right, &[46759]),                     // browOuterUpRight
        rows(Both, &[46835]),                      // cheekPuff
        rows(Left, &[46782]),                      // cheekSquintLeft
        rows(Right, &[46782]),                     // cheekSquintRight
        rows(Left, &[46785]),                      // eyeBlinkLeft
        rows(Right, &[46785]),                     // eyeBlinkRight
        rows(Left, LOOK_DOWN),                     // eyeLookDownLeft
        rows(Right, LOOK_DOWN),                    // eyeLookDownRight
        rows(Left, &[49056]),                      // eyeLookInLeft
        rows(Right, &[49056]),                     // eyeLookInRight
        rows(Left, &[49054]),                      // eyeLookOutLeft
        rows(Right, &[49054]),                     // eyeLookOutRight
        rows(Left, LOOK_UP),                       // eyeLookUpLeft
        rows(Right, LOOK_UP),                      // eyeLookUpRight
        rows(Left, &[46785]),                      // eyeSquintLeft
        rows(Right, &[46785]),                     // eyeSquintRight
        rows(Left, &[49048]),                      // eyeWideLeft
        rows(Right, &[49048]),                     // eyeWideRight
        rows(Both, &[49016, 49012, 48997]),        // jawForward
        JAW_ASIDE,                                 // jawLeft
        rows(Both, &[49016, 46304, 46326, 46321]), // jawOpen
        JAW_ASIDE,                                 // jawRight
        ORIS,                                      // mouthClose
        rows(Left, &[46835]),                      // mouthDimpleLeft
        rows(Right, &[46835]),                     // mouthDimpleRight
        rows(Left, &[46829]),                      // mouthFrownLeft
        rows(Right, &[46829]),                     // mouthFrownRight
        ORIS,                                      // mouthFunnel
        0,                                         // mouthLeft
        rows(Left, &[46817]),                      // mouthLowerDownLeft
        rows(Right, &[46817]),                     // mouthLowerDownRight
        ORIS,                                      // mouthPressLeft
        ORIS,                                      // mouthPressRight
        rows(Both, &[49102, 49104]),               // mouthPucker
        0,                                         // mouthRight
        ORIS,                                      // mouthRollLower
        ORIS,                                      // mouthRollUpper
        rows(Both, &[46826]),                      // mouthShrugLower
        0,                                         // mouthShrugUpper
        rows(Left, &[46812]),                      // mouthSmileLeft
        rows(Right, &[46812]),                     // mouthSmileRight
        rows(Left, &[46839]),                      // mouthStretchLeft
        rows(Right, &[46839]),                     // mouthStretchRight
        rows(Left, &[46806]),                      // mouthUpperUpLeft
        rows(Right, &[46806]),                     // mouthUpperUpRight
        rows(Left, &[46803]),                      // noseSneerLeft
        rows(Right, &[46803]),                     // noseSneerRight
    ]
};

/// The muscles that take part when these channels move: one bit per channel in,
/// one bit per [`Muscle::row`] out. Bits beyond the channels mean nothing.
#[must_use]
pub fn muscles(channels: u64) -> u64 {
    (0..CHANNELS)
        .filter(|c| channels >> c & 1 == 1)
        .fold(0, |mask, c| mask | CONTRACT[c])
}

/// The channels this muscle takes part in, one bit each.
#[must_use]
pub fn channels(muscle: Muscle) -> u64 {
    (0..CHANNELS)
        .filter(|&c| CONTRACT[c] >> muscle.row() & 1 == 1)
        .fold(0, |mask, c| mask | 1 << c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> impl Iterator<Item = Muscle> {
        (0..MUSCLES).filter_map(Muscle::at)
    }

    fn ids(channel: usize) -> Vec<u32> {
        let mask = muscles(1 << channel);
        all()
            .filter(|m| mask >> m.row() & 1 == 1)
            .map(Muscle::fma_id)
            .collect()
    }

    #[test]
    fn a_row_is_an_address_both_ways() {
        const { assert!(MUSCLES <= 64) };
        for m in all() {
            assert_eq!(Muscle::of(m.fma_id()), Some(m), "{} twice", m.fma_id());
        }
        assert_eq!(Muscle::at(MUSCLES), None);
        assert_eq!(Muscle::of(7203), None, "a kidney is no muscle");
    }

    #[test]
    fn a_channel_of_one_side_moves_that_side() {
        assert_eq!(ids(44), [46813]); // left zygomaticus major
        assert_eq!(ids(45), [46812]);
        assert_eq!(ids(1), [46797, 46800, 55611]);
        assert_eq!(ids(3), [46759, 46760]);
        assert_eq!(ids(32), [46841]);
        assert_eq!(ids(46), [46840]); // left risorius, without platysma
        // Turning both eyes left: the left one out, the right one in.
        assert_eq!((ids(15), ids(14)), (vec![49055], vec![49056]));
    }

    #[test]
    fn left_and_right_channels_are_mirror_images() {
        let mirrored = |m: u64| {
            let right = 0x5555_5555_5555_5555 & !ORIS;
            (m & right) << 1 | (m & !ORIS) >> 1 & right | m & ORIS
        };
        let lefts = [
            1, 4, 7, 9, 11, 13, 15, 17, 19, 21, 28, 30, 34, 36, 44, 46, 48, 50,
        ];
        for left in lefts {
            assert_eq!(mirrored(CONTRACT[left]), CONTRACT[left + 1], "{left}");
        }
        let of_a_side = lefts.iter().fold(0u64, |m, c| m | 3 << c);
        for c in (0..CHANNELS).filter(|c| of_a_side >> c & 1 == 0) {
            assert_eq!(mirrored(CONTRACT[c]), CONTRACT[c], "{c}");
        }
    }

    #[test]
    fn only_platysma_has_no_channel_and_four_channels_have_no_muscle() {
        let still: Vec<_> = all()
            .filter(|&m| channels(m) == 0)
            .map(Muscle::fma_id)
            .collect();
        assert_eq!(still, [45739, 45740]);
        let without: Vec<_> = (0..CHANNELS).filter(|&c| muscles(1 << c) == 0).collect();
        assert_eq!(without, [0, 33, 39, 43]);
    }

    #[test]
    fn together_they_are_the_union_and_strangers_add_nothing() {
        let smile = 1 << 44 | 1 << 45;
        assert_eq!(muscles(smile), CONTRACT[44] | CONTRACT[45]);
        assert_eq!(muscles(smile | u64::MAX << CHANNELS), muscles(smile));
        assert_eq!(muscles(0), 0);
        let lid = Muscle::of(46786).unwrap();
        assert_eq!(channels(lid), 1 << 9 | 1 << 19, "a blink and a squint");
    }
}
