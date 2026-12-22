//! loom's type, corner and spacing scales: the sizes text, rounding and gaps come in. New code picks from
//! these; a value between two steps is a slip, folded to the nearer one.

/// Badges, counts, fine print.
pub const TEXT_XS: f32 = 11.;
/// Hints, labels, secondary lines.
pub const TEXT_SM: f32 = 12.;
/// Body text in panels, menus and lists.
pub const TEXT_MD: f32 = 13.;
/// The conversation's text at its normal zoom.
pub const TEXT_LG: f32 = 15.;
/// Titles: a page's, a dialog's, a new chat's project.
pub const TEXT_XL: f32 = 17.;
/// Big figures: Home's counts and the values of its cards.
pub const TEXT_BIG: f32 = 28.;

/// Small controls, chips, check boxes.
pub const RADIUS_XS: f32 = 4.;
/// Buttons, rows, fields.
pub const RADIUS_SM: f32 = 6.;
/// Cards, code boxes, bubbles.
pub const RADIUS_MD: f32 = 8.;
/// Panels, dialogs, islands. (Pills and dots: `rounded_full`.)
pub const RADIUS_LG: f32 = 12.;

/// Space inside a group: a card's name to what it holds. (Every gap a multiple of 4.)
pub const SPACE_SM: f32 = 8.;
/// Space between groups: a card's padding, the gap between cards.
pub const SPACE_LG: f32 = 16.;

/// An icon beside a name or label.
pub const ICON: f32 = 16.;
/// A chevron, or an icon in a badge or beside small text.
pub const ICON_SM: f32 = 12.;
/// An icon alone in the strip at the window's side.
pub const ICON_STRIP: f32 = 18.;
/// An agent's or a step's state mark.
pub const MARK: f32 = 9.;
