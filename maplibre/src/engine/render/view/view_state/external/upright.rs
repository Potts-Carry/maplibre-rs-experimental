//! Which way up the symbols of an external eye stand.

use cgmath::InnerSpace;

use super::{ExternalViewError, EyeFrame, SymbolUp};

/// Tilt from straight along the up direction below which symbols start to turn from that
/// direction to the screen's up.
///
/// An eye that looks straight down sees no up of the ground in its picture, and near there a
/// small nod of the head swings that direction round. Spread over fifteen degrees, a rolled
/// word turns by a few degrees for each degree of a nod; over much less it would twitch with
/// the head, and over much more words would follow the head's roll in views that are plainly
/// tilted.
const STEEP_DEGREES: f64 = 15.0;

/// The direction the host names, along the eye's right and up, with the sine of the angle
/// between it and the line of sight for a length; `None` where the symbols stand up to the
/// ground.
///
/// Seen through the middle of the picture, a post that stands that way points there: its foot
/// and its top differ on the screen by this vector over their depth.
pub(super) fn host_up(
    symbol_up: SymbolUp,
    frame: &EyeFrame,
) -> Result<Option<[f64; 2]>, ExternalViewError> {
    let SymbolUp::Toward(direction) = symbol_up else {
        return Ok(None);
    };
    let length = direction.magnitude();
    if !length.is_finite() || length <= 0.0 {
        return Err(ExternalViewError::InvalidSymbolUp { direction });
    }
    let up = direction / length;
    Ok(Some([up.dot(frame.right), up.dot(frame.up)]))
}

/// The clockwise turn, in radians, that makes a symbol which would stand along the screen
/// stand up to a direction in the middle of an eye's sight.
///
/// `up_in_eye` is that direction's unit vector along the eye's right and up: how the eye rolls
/// about its line of sight, with the sine of its tilt from looking along the direction for a
/// length. One turn for the whole view keeps its words parallel, whatever is under or beside
/// the eye.
///
/// For the ground's up it is also one turn for two eyes that look the same way. Two eyes
/// aimed at one near point meet the ground at two tilts and take two turns, which grow apart
/// without limit as they look straight down; a host with such eyes names a direction of its
/// own surroundings instead, see [`SymbolUp`].
///
/// Up to [`STEEP_DEGREES`] the screen's up is mixed in, all of it straight along the direction
/// and none at the end. The words then turn little by little with the tilt but at one place:
/// at half that sine an eye that is upside down sees the two ups cancel, and some such place
/// must be, since straight down the words turn with the head and tilted they do not.
pub(super) fn symbol_turn(up_in_eye: [f64; 2]) -> f64 {
    let [right, up] = up_in_eye;
    let screen = (STEEP_DEGREES.to_radians().sin() - right.hypot(up)).max(0.0);
    right.atan2(up + screen)
}

#[cfg(test)]
mod tests;
