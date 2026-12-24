//! What the muscles of `myth_face` (`0x1A01`) are: their FMA numbers.
//!
//! The class names its muscles and fixes their positions; the anatomy behind
//! each name is here. [`crate::face`] answers another question (which muscles
//! take part in a landmarker channel) for a table that also has the muscles of
//! the eyeball and the jaw, and that has no row for the six muscles no channel
//! shows.

/// The side of the face a `myth_face` row is about: the person's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    /// The person's right.
    Right,
    /// The person's left.
    Left,
}

/// FMA numbers of the right-sided muscles, in the field order of `myth_face`.
/// The left one has the next number.
const RIGHT: [u32; 23] = [
    46759, // frontalis
    46796, // corrugator supercilii
    55610, // procerus
    46799, // depressor supercilii
    46782, // orbicularis oculi, orbital part
    46785, // orbicularis oculi, palpebral part
    55606, // nasalis
    46803, // levator labii superioris alaeque nasi
    46806, // levator labii superioris
    46814, // zygomaticus minor
    46812, // zygomaticus major
    46823, // levator anguli oris
    46839, // risorius
    46835, // buccinator
    46829, // depressor anguli oris
    46817, // depressor labii inferioris
    46826, // mentalis
    45739, // platysma
    55608, // depressor septi nasi
    46763, // temporoparietalis
    46761, // occipitalis
    49102, // incisivus labii superioris
    49104, // incisivus labii inferioris
];

/// Orbicularis oris, the field after them. It has no side.
const ORBICULARIS_ORIS: u32 = 46841;

/// The FMA number of the muscle at this field position of a `myth_face` row;
/// `None` where the field is no muscle.
///
/// ```
/// use ogar_fma::myth_face::{Side, fma_id};
/// assert_eq!(fma_id(10, Side::Left), Some(46813)); // left zygomaticus major
/// assert_eq!(fma_id(24, Side::Left), None); // skin
/// ```
#[must_use]
pub fn fma_id(position: u8, side: Side) -> Option<u32> {
    let position = usize::from(position);
    match RIGHT.get(position) {
        Some(right) => Some(right + u32::from(side == Side::Left)),
        None => (position == RIGHT.len()).then_some(ORBICULARIS_ORIS),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::face::Muscle;

    #[test]
    fn muscles_have_a_number_and_skin_has_none() {
        let mut seen = std::collections::HashSet::new();
        for (position, field) in ogar_vocab::myth_face().attributes.iter().enumerate() {
            let is_skin = ["_out", "_up", "_front"]
                .iter()
                .any(|axis| field.name.ends_with(axis));
            for side in [Side::Right, Side::Left] {
                let id = fma_id(position as u8, side);
                assert_eq!(id.is_none(), is_skin, "{}", field.name);
                seen.extend(id);
            }
        }
        assert_eq!(seen.len(), 23 * 2 + 1, "two muscles share a number");
    }

    #[test]
    fn only_the_six_muscles_without_a_channel_are_missing_from_the_channel_table() {
        let missing: Vec<String> = ogar_vocab::myth_face()
            .attributes
            .into_iter()
            .enumerate()
            .filter(|(p, _)| {
                fma_id(*p as u8, Side::Left).is_some_and(|id| Muscle::of(id).is_none())
            })
            .map(|(_, field)| field.name)
            .collect();
        assert_eq!(
            missing,
            [
                "nasalis",
                "zygomaticus_minor",
                "levator_anguli_oris",
                "depressor_septi_nasi",
                "temporoparietalis",
                "occipitalis",
            ]
        );
    }
}
