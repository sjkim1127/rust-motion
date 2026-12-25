//! Shuffled, Owen-scrambled Sobol sampling. The sequence is computed with integers only, so it
//! is identical on every machine. A sample is a pure function of
//! (seed, pixel, sample index, dimension).
//!
//! The sampler is written from the mathematical definitions:
//!
//! - The points are the first two dimensions of Sobol's sequence (1967), a (0,2)-sequence in
//!   base 2. The first is the bit-reversed index (van der Corput). The generator matrix of the
//!   second is Pascal's triangle modulo 2, see `sobol_second`.
//! - Owen's nested uniform scrambling ("Randomly Permuted (t,m,s)-Nets and (t,s)-Sequences",
//!   1995) flips each binary digit by a random bit chosen by the digits above it, see
//!   `owen_scramble`. The random bits come from a hash.
//! - The same scramble applied to the sample index shuffles it, so that one two-dimensional
//!   sequence can be reused for every dimension of a path. Burley, "Practical Hash-based Owen
//!   Scrambling" (2020), describes this arrangement; no code is taken from it.
//! - The multipliers and shifts in `hash` are the two-round parameters that Chris Wellons'
//!   hash-prospector lists as found by TheIronBorn. That project is released into the public
//!   domain (Unlicense), <https://github.com/skeeto/hash-prospector>.

pub fn hash(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x21f0_aaad);
    x ^= x >> 15;
    x = x.wrapping_mul(0x735a_2d97);
    x ^ (x >> 15)
}

pub fn hash2(a: u32, b: u32) -> u32 {
    hash(a ^ hash(b).wrapping_add(0x9e37_79b9))
}

/// Uniform float in [0, 1) from a hash, for layout jitter.
pub fn unit(seed: u32, i: u32) -> f32 {
    to_unit(hash2(seed, i))
}

fn to_unit(x: u32) -> f32 {
    (x >> 8) as f32 * (1.0 / 16_777_216.0)
}

/// Owen's nested uniform scramble of the binary fraction whose first digit is bit 31 of `x`,
/// applied to its leading `digits` digits.
///
/// Digit `k`, counted from the top, is flipped by a pseudo-random bit that depends only on `key`
/// and the `k` digits above it. Each such prefix is a node of a binary tree, numbered like a heap:
/// the root is 1 and the children of node `n` are `2n` and `2n + 1`. A node number is therefore a
/// one followed by the digits that lead to it.
fn owen_scramble(x: u32, key: u32, digits: u32) -> u32 {
    // A one above the digits of `x`, so that each shift below leaves a node number.
    let path = (x >> 1) | (1 << 31);
    (0..digits).fold(x, |out, k| {
        let node = path >> (31 - k);
        let flip = hash(key ^ node.wrapping_mul(0x9e37_79b9)) >> 31;
        out ^ (flip << (31 - k))
    })
}

/// The second dimension of Sobol's sequence.
///
/// Digit `j` of column `k` of its generator matrix is the binomial coefficient C(k, j) modulo 2,
/// which by Lucas' theorem is one exactly when the set bits of `j` are among those of `k`. Digit
/// `j` of the point is therefore the parity of the index bits at all positions whose number
/// contains `j`. Five butterfly steps, one for each bit of a position number, add them up.
fn sobol_second(index: u32) -> u32 {
    let mut parity = index;
    for (stride, lower) in [
        (1, 0x5555_5555),
        (2, 0x3333_3333),
        (4, 0x0f0f_0f0f),
        (8, 0x00ff_00ff),
        (16, 0x0000_ffff),
    ] {
        parity ^= (parity >> stride) & lower;
    }
    // Digit 0 is the most significant bit of the fraction.
    parity.reverse_bits()
}

pub struct Sampler {
    index: u32,
    key: u32,
    dim: u32,
}

impl Sampler {
    pub fn new(seed: u32, pixel: u32, index: u32) -> Sampler {
        Sampler {
            index,
            key: hash2(seed, pixel),
            dim: 0,
        }
    }

    /// The next two-dimensional sample: a point of the sequence, shuffled and scrambled with keys
    /// that belong to this pixel and dimension.
    pub fn next2(&mut self) -> (f32, f32) {
        let key = hash2(self.key, self.dim);
        self.dim += 1;
        let index = owen_scramble(self.index, hash2(key, 0), 32);
        // `to_unit` keeps 24 digits, so the rest need no scrambling.
        let x = owen_scramble(index.reverse_bits(), hash2(key, 1), 24);
        let y = owen_scramble(sobol_second(index), hash2(key, 2), 24);
        (to_unit(x), to_unit(y))
    }

    pub fn next1(&mut self) -> f32 {
        self.next2().0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_dimension_has_pascal_generator_matrix() {
        for k in 0..32u32 {
            let column = (0..32)
                .filter(|j| j & k == *j)
                .fold(0u32, |c, j| c | (1 << (31 - j)));
            assert_eq!(sobol_second(1 << k), column, "column {k}");
        }
        // The map is linear over the integers modulo 2.
        for i in 0..1000 {
            let (a, b) = (hash2(1, i), hash2(2, i));
            assert_eq!(sobol_second(a ^ b), sobol_second(a) ^ sobol_second(b));
        }
    }

    #[test]
    fn scrambling_keeps_the_binary_tree() {
        // Two inputs that first differ at digit k give outputs that first differ at digit k.
        for i in 0..20_000 {
            let a = hash2(3, i);
            let b = a ^ (hash2(4, i) >> (i % 32));
            let key = hash2(5, i);
            let (sa, sb) = (owen_scramble(a, key, 32), owen_scramble(b, key, 32));
            assert_eq!((a ^ b).leading_zeros(), (sa ^ sb).leading_zeros());
        }
    }

    #[test]
    fn scrambled_digits_are_uniform_over_keys() {
        // Chi-square of 16x16 joint bins of two fixed points that share their first four digits:
        // the next four digits of each must be independent and uniform over keys.
        let (a, b) = (0x3000_0000u32, 0x3900_0000u32);
        let keys = 1u32 << 17;
        let mut bins = [0u32; 256];
        for i in 0..keys {
            let key = hash2(6, i);
            // digits 4 to 7 of each result
            let x = (owen_scramble(a, key, 24) >> 24) & 15;
            let y = (owen_scramble(b, key, 24) >> 24) & 15;
            bins[(x * 16 + y) as usize] += 1;
        }
        // The two points differ at digit 4, so their results always do too.
        let mut chi = 0.0f64;
        for (i, &count) in bins.iter().enumerate() {
            let (x, y) = (i / 16, i % 16);
            let expected = if (x >> 3) != (y >> 3) {
                f64::from(keys) / 128.0
            } else {
                assert_eq!(count, 0);
                continue;
            };
            chi += (f64::from(count) - expected).powi(2) / expected;
        }
        // 127 degrees of freedom; 190 is beyond the 99.9th percentile.
        assert!(chi < 190.0, "chi-square {chi}");
    }

    #[test]
    fn power_of_two_prefixes_are_nets() {
        // Each of the first 2^m points must fall alone into every dyadic box of area 2^-m.
        for (pixel, dim) in [(0, 0), (1, 0), (917, 3), (1_000_003, 11)] {
            for m in 0..=9u32 {
                let points: Vec<(f32, f32)> = (0..1 << m)
                    .map(|i| {
                        let mut s = Sampler::new(7, pixel, i);
                        for _ in 0..dim {
                            s.next2();
                        }
                        s.next2()
                    })
                    .collect();
                for p in 0..=m {
                    let mut seen = vec![false; 1 << m];
                    for &(x, y) in &points {
                        let col = (x * (1u32 << p) as f32) as usize;
                        let row = (y * (1u32 << (m - p)) as f32) as usize;
                        let cell = (row << p) | col;
                        assert!(!seen[cell], "pixel {pixel} dim {dim} m {m} p {p}");
                        seen[cell] = true;
                    }
                }
            }
        }
    }
}
