//! Color math and text for the color picker. Pure code.

/// Straight RGBA from premultiplied RGBA.
pub fn unpremultiply([r, g, b, a]: [u8; 4]) -> [u8; 4] {
    if a == 0 {
        return [0; 4];
    }
    let undo = |c: u8| ((u32::from(c) * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8;
    [undo(r), undo(g), undo(b), a]
}

/// `#RRGGBB` for a 0x00RRGGBB color.
pub fn hex(rgb: u32) -> String {
    format!("#{:06X}", rgb & 0xFF_FFFF)
}

/// The RGB part of straight RGBA as 0x00RRGGBB.
pub fn rgb([r, g, b, _]: [u8; 4]) -> u32 {
    u32::from_be_bytes([0, r, g, b])
}

/// How see-through `alpha` is, as a whole percent. Only fully opaque is 100%.
fn percent(alpha: u8) -> u32 {
    u32::from(alpha) * 100 / 255
}

/// What the picker shows for a straight RGBA color: `#3A7D44`, with the
/// opacity when it isn't opaque (`#3A7D44 · 60%`), or "Transparent".
pub fn describe(rgba: [u8; 4]) -> String {
    match rgba[3] {
        0 => "Transparent".into(),
        255 => hex(rgb(rgba)),
        a => format!("{} · {}%", hex(rgb(rgba)), percent(a)),
    }
}

/// What a click puts on the clipboard: `#RRGGBB`, or `#RRGGBBAA` when the color is see-through.
pub fn clipboard_text(rgba: [u8; 4]) -> String {
    match rgba[3] {
        255 => hex(rgb(rgba)),
        a => format!("{}{a:02X}", hex(rgb(rgba))),
    }
}

/// Whether the screen shows `screen` (0x00RRGGBB) differently from the
/// picture's own color `exact`: it is see-through, so the background mixes
/// in, or a channel is off by more than rounding.
pub fn differ(exact: [u8; 4], screen: u32) -> bool {
    let [_, r, g, b] = screen.to_be_bytes();
    let far = |x: u8, y: u8| x.abs_diff(y) > 2;
    exact[3] != 255 || far(exact[0], r) || far(exact[1], g) || far(exact[2], b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpremultiply_undoes_alpha() {
        assert_eq!(unpremultiply([0, 0, 0, 0]), [0, 0, 0, 0]);
        assert_eq!(unpremultiply([10, 20, 30, 255]), [10, 20, 30, 255]);
        // 50% red is stored as half red.
        assert_eq!(unpremultiply([128, 0, 0, 128]), [255, 0, 0, 128]);
        assert_eq!(unpremultiply([35, 75, 41, 153]), [58, 125, 68, 153]);
    }

    #[test]
    fn colors_read_plainly() {
        assert_eq!(hex(0x3A7D44), "#3A7D44");
        assert_eq!(describe([0x3A, 0x7D, 0x44, 255]), "#3A7D44");
        assert_eq!(describe([0x3A, 0x7D, 0x44, 153]), "#3A7D44 · 60%");
        // Almost opaque doesn't round up to 100%.
        assert_eq!(describe([0, 0, 0, 254]), "#000000 · 99%");
        assert_eq!(describe([1, 2, 3, 0]), "Transparent");
        assert_eq!(clipboard_text([0x3A, 0x7D, 0x44, 255]), "#3A7D44");
        assert_eq!(clipboard_text([0x3A, 0x7D, 0x44, 0x99]), "#3A7D4499");
    }

    #[test]
    fn screen_differs_when_see_through_or_off() {
        assert!(!differ([0x3A, 0x7D, 0x44, 255], 0x3A7D44));
        // Rounding in drawing and blending is not a difference.
        assert!(!differ([0x3A, 0x7D, 0x44, 255], 0x3C7B44));
        assert!(differ([0x3A, 0x7D, 0x44, 255], 0x3A7D50));
        assert!(differ([0x3A, 0x7D, 0x44, 200], 0x3A7D44));
    }
}
