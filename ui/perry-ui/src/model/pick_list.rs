//! The selected row of a list in a popover. The keys Up and Down move it.

/// The row after a move of `delta` rows (`-1` is up, `1` is down). The list wraps. With no row
/// selected, down gives the first row and up gives the last. An empty list has no row.
pub fn step(current: Option<usize>, delta: i32, len: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let len_i = len as i64;
    let next = match current {
        Some(i) => (i as i64 + i64::from(delta)).rem_euclid(len_i),
        None if delta < 0 => len_i - 1,
        None => 0,
    };
    Some(next as usize)
}

/// Keep a selected row inside a list that got shorter.
pub fn clamp(current: Option<usize>, len: usize) -> Option<usize> {
    current.filter(|i| *i < len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_selection_moves_and_wraps() {
        assert_eq!(step(None, 1, 3), Some(0));
        assert_eq!(step(None, -1, 3), Some(2));
        assert_eq!(step(Some(2), 1, 3), Some(0));
        assert_eq!(step(Some(0), -1, 3), Some(2));
        assert_eq!(step(Some(1), 1, 3), Some(2));
        assert_eq!(step(Some(1), 1, 0), None);
        assert_eq!(clamp(Some(3), 3), None);
        assert_eq!(clamp(Some(2), 3), Some(2));
    }
}
