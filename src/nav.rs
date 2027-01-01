//! Cursor movement for keyboard-driven menus.

/// Moves `cursor` by `delta` within `len` items, wrapping at both ends. Returns 0 when there are no items.
pub fn step(cursor: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    (cursor as isize + delta).rem_euclid(len as isize) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_down_and_up() {
        assert_eq!(step(0, 3, 1), 1);
        assert_eq!(step(1, 3, 1), 2);
        assert_eq!(step(2, 3, -1), 1);
    }

    #[test]
    fn wraps_at_both_ends() {
        assert_eq!(step(2, 3, 1), 0);
        assert_eq!(step(0, 3, -1), 2);
    }

    #[test]
    fn single_item_stays_put() {
        assert_eq!(step(0, 1, 1), 0);
        assert_eq!(step(0, 1, -1), 0);
    }

    #[test]
    fn empty_menu_is_always_zero() {
        assert_eq!(step(0, 0, 1), 0);
        assert_eq!(step(5, 0, -1), 0);
    }

    #[test]
    fn large_steps_and_out_of_range_cursors_still_land_inside() {
        assert_eq!(step(1, 4, 9), 2);
        assert_eq!(step(1, 4, -9), 0);
        assert_eq!(step(10, 3, 1), 2);
    }
}
