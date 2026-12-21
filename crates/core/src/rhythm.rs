//! Euclidean rhythm generation.

/// Distributes `pulses` onsets over `steps` positions as evenly as possible
/// (Bjorklund's algorithm, in the form given by Toussaint, 2005), then rotates
/// left by `rotation`.
pub fn euclidean(steps: u32, pulses: u32, rotation: i32) -> Vec<bool> {
    let mut pattern = bjorklund(steps, pulses.min(steps));
    if steps > 0 {
        pattern.rotate_left(rotation.rem_euclid(steps as i32) as usize);
    }
    pattern
}

/// Toussaint's canonical form: distribute by repeatedly pairing the two
/// groups, with the larger group's leftovers becoming the remainder.
fn bjorklund(steps: u32, pulses: u32) -> Vec<bool> {
    if steps == 0 {
        return Vec::new();
    }
    if pulses == 0 {
        return vec![false; steps as usize];
    }
    let mut a: Vec<Vec<bool>> = vec![vec![true]; pulses as usize];
    let mut b: Vec<Vec<bool>> = vec![vec![false]; (steps - pulses) as usize];

    while b.len() > 1 {
        let pairs = a.len().min(b.len());
        let merged: Vec<Vec<bool>> = (0..pairs)
            .map(|i| {
                let mut group = a[i].clone();
                group.extend_from_slice(&b[i]);
                group
            })
            .collect();
        let leftover_a = a.split_off(pairs);
        let leftover_b = b.split_off(pairs);
        a = merged;
        b = if leftover_a.is_empty() {
            leftover_b
        } else {
            leftover_a
        };
    }

    a.into_iter().chain(b).flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(pattern: &[bool]) -> String {
        pattern
            .iter()
            .map(|&on| if on { 'x' } else { '.' })
            .collect()
    }

    #[test]
    fn matches_toussaint_canonical_table() {
        let cases = [
            (1, 4, "x..."),
            (2, 5, "x.x.."),
            (3, 4, "xxx."),
            (3, 7, "x.x.x.."),
            (3, 8, "x..x..x."),
            (4, 7, "x.x.x.x"),
            (4, 9, "x.x.x.x.."),
            (5, 7, "x.xx.xx"),
            (5, 8, "x.xx.xx."),
            (5, 12, "x..x.x..x.x."),
            (5, 16, "x..x..x..x..x..."),
            (7, 12, "x.xx.x.xx.x."),
            (0, 8, "........"),
            (8, 8, "xxxxxxxx"),
        ];
        for (pulses, steps, expected) in cases {
            assert_eq!(
                render(&euclidean(steps, pulses, 0)),
                expected,
                "E({pulses},{steps})"
            );
        }
    }

    #[test]
    fn rotation_shifts_the_pattern() {
        assert_eq!(render(&euclidean(8, 3, 1)), "..x..x.x");
    }

    #[test]
    fn length_and_pulse_count() {
        for steps in 1..=32u32 {
            for pulses in 0..=steps {
                let pattern = euclidean(steps, pulses, 0);
                assert_eq!(pattern.len(), steps as usize);
                assert_eq!(pattern.iter().filter(|&&on| on).count(), pulses as usize);
            }
        }
    }

    #[test]
    fn gaps_differ_by_at_most_one() {
        for steps in 2..=32u32 {
            for pulses in 2..=steps {
                let pattern = euclidean(steps, pulses, 0);
                let onsets: Vec<usize> = pattern
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &on)| on.then_some(i))
                    .collect();
                let gaps: Vec<usize> = (0..onsets.len())
                    .map(|i| {
                        let next = onsets[(i + 1) % onsets.len()];
                        let current = onsets[i];
                        if next > current {
                            next - current
                        } else {
                            next + steps as usize - current
                        }
                    })
                    .collect();
                let min = *gaps.iter().min().unwrap();
                let max = *gaps.iter().max().unwrap();
                assert!(max - min <= 1, "E({pulses},{steps}) gaps {gaps:?}");
            }
        }
    }
}
