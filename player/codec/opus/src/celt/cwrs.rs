//! CELT combinatorial PVQ pulse decoding (`cwrs.c`) for decode path.

use crate::entropy::EcDec;

/// Result of decoding one CWRS PVQ codeword.
#[derive(Debug, Clone)]
pub(crate) struct PulseDecode {
    pub yy: u32,
    pub pulses: Vec<i32>,
    pub nc: u32,
    pub index: u32,
}

/// Compute U(n, k) row up to `k+1` and return V(n, k).
///
/// Params: `n` dimensions, `k` pulses.
/// Returns: `(u_row, v_nk)` where `u_row[i] = U(n, i)`.
fn ncwrs_urow(n: usize, k: usize) -> (Vec<u32>, u32) {
    let len = k + 2;
    let mut u = vec![0u32; len];
    u[0] = 0;
    u[1] = 1;
    for (idx, item) in u.iter_mut().enumerate().skip(2) {
        *item = ((idx as u32) << 1) - 1;
    }
    for _ in 2..n {
        unext(&mut u[1..], 1);
    }
    let v = u[k].wrapping_add(u[k + 1]);
    (u, v)
}

/// Advance one recurrence row for U-table generation.
///
/// Params: mutable row slice and first base value.
/// Returns: nothing.
fn unext(u: &mut [u32], mut u0: u32) {
    if u.len() < 2 {
        return;
    }
    for j in 1..u.len() {
        let u1 = u[j].wrapping_add(u[j - 1]).wrapping_add(u0);
        u[j - 1] = u0;
        u0 = u1;
    }
    let last = u.len() - 1;
    u[last] = u0;
}

/// Step recurrence backwards for one dimension removal.
///
/// Params: mutable row slice and first base value.
/// Returns: nothing.
fn uprev(u: &mut [u32], mut u0: u32) {
    if u.len() < 2 {
        return;
    }
    for j in 1..u.len() {
        let u1 = u[j].wrapping_sub(u[j - 1]).wrapping_sub(u0);
        u[j - 1] = u0;
        u0 = u1;
    }
    let last = u.len() - 1;
    u[last] = u0;
}

/// Decode CWRS index into signed pulse vector.
///
/// Params: `n` dimensions, `k` pulses, index `idx`, and mutable U-row scratch.
/// Returns: `(sum_of_squares, decoded_vector)`.
fn cwrsi(n: usize, mut k: usize, mut idx: u32, u: &mut [u32]) -> (u32, Vec<i32>) {
    let mut yy = 0u32;
    let mut y = vec![0i32; n];
    for yj in y.iter_mut().take(n) {
        let p = u[k + 1];
        let neg = idx >= p;
        if neg {
            idx = idx.wrapping_sub(p);
        }
        let yk = k;
        let mut cur = u[k];
        while cur > idx {
            k -= 1;
            cur = u[k];
        }
        idx = idx.wrapping_sub(cur);
        let mut val = (yk - k) as i32;
        if neg {
            val = -val;
        }
        *yj = val;
        yy = yy.wrapping_add((val * val) as u32);
        uprev(&mut u[..=k + 1], 0);
    }
    (yy, y)
}

/// Decode PVQ pulses from range coder.
///
/// Params: range decoder, `n` dimensions and `k` pulses.
/// Returns: `(sum_of_squares, decoded_signed_pulses)`.
pub(crate) fn decode_pulses(dec: &mut EcDec<'_>, n: usize, k: usize) -> PulseDecode {
    if n == 0 || k == 0 {
        return PulseDecode {
            yy: 0,
            pulses: vec![0; n],
            nc: 0,
            index: 0,
        };
    }
    let (mut u, nc) = ncwrs_urow(n, k);
    let idx = dec.dec_uint(nc.max(2));
    let (yy, pulses) = cwrsi(n, k, idx, &mut u);
    PulseDecode {
        yy,
        pulses,
        nc,
        index: idx,
    }
}

// CELT's U is symmetric. Precompute only the narrow strip reached by
// 32-bit codewords, instead of rebuilding a row and reversing the
// recurrence for every output pulse of every band.
const SMALL: usize = 16;
const LARGE: usize = 256;
static U: [[u32; LARGE + 1]; SMALL + 1] = {
    let mut t = [[0u32; LARGE + 1]; SMALL + 1];
    t[0][0] = 1;
    let mut n = 1;
    while n <= SMALL {
        let mut k = 1;
        while k <= LARGE {
            t[n][k] = t[n - 1][k]
                .wrapping_add(t[n][k - 1])
                .wrapping_add(t[n - 1][k - 1]);
            k += 1;
        }
        n += 1;
    }
    t
};
#[inline(always)]
fn u(n: usize, k: usize) -> u32 {
    U[n.min(k)][n.max(k)]
}

fn unpack(y: &mut [i32], mut k: usize, mut idx: u32) -> u32 {
    let n = y.len();
    let mut energy = 0u32;
    let (body, tail) = y.split_at_mut(n - 2);
    for (i, out) in body.iter_mut().enumerate() {
        if k == 0 {
            return energy;
        }
        let d = n - i;
        let start = k;
        let neg;
        if d <= SMALL {
            // For the most common, short subbands keep a single row hot.
            let row = &U[d];
            let boundary = row[k + 1];
            neg = idx >= boundary;
            idx -= if neg { boundary } else { 0 };
            while row[k] > idx {
                k -= 1;
            }
            idx -= row[k];
        } else {
            let boundary = u(d, k + 1);
            neg = idx >= boundary;
            idx -= if neg { boundary } else { 0 };
            while u(d, k) > idx {
                k -= 1
            }
            idx -= u(d, k);
        }
        let val = (start - k) as i32;
        *out = if neg { -val } else { val };
        energy += (val * val) as u32;
    }
    // U(2,k) = 2*k-1 (k>0). Successive nonzero magnitudes occupy
    // two indices, with the last sign determined by the low bit.
    let split = 2 * k as u32 + 1;
    let neg = idx >= split;
    idx -= if neg { split } else { 0 };
    let last = ((idx + 1) >> 1).min(k as u32) as i32;
    let first = k as i32 - last;
    tail[0] = if neg { -first } else { first };
    tail[1] = if idx & 1 == 0 { -last } else { last };
    energy + (first * first + last * last) as u32
}

#[inline]
pub(crate) fn read_into(dec: &mut EcDec<'_>, y: &mut [i32], k: usize) -> (u32, u32, u32) {
    let n = y.len();
    if n < 2 || k == 0 || n.min(k + 1) > SMALL || n.max(k + 1) > LARGE {
        let r = decode_pulses(dec, n, k);
        y.copy_from_slice(&r.pulses);
        return (r.yy, r.nc, r.index);
    }
    let nc = u(n, k).wrapping_add(u(n, k + 1));
    let index = dec.dec_uint(nc.max(2));
    let energy = unpack(y, k, index);
    (energy, nc, index)
}

#[test]
fn last_pair_matches_every_codeword() {
    for k in 1..=128 {
        let (row, nc) = ncwrs_urow(2, k);
        for idx in 0..nc {
            let mut pair = [0; 2];
            let energy = unpack(&mut pair, k, idx);
            let (expected, reference) = cwrsi(2, k, idx, &mut row.clone());
            assert_eq!(pair.as_slice(), reference.as_slice());
            assert_eq!(energy, expected);
        }
    }
}

#[test]
fn fast_matches_recurrence() {
    for n in 2..=176 {
        for k in 1..=128 {
            if n.min(k + 1) > SMALL {
                continue;
            }
            let (row, nc) = ncwrs_urow(n, k);
            assert_eq!(nc, u(n, k).wrapping_add(u(n, k + 1)));
            if nc < 2 {
                continue;
            }
            for i in [0, nc / 3, nc / 2, nc - 1] {
                let mut y = vec![0; n];
                let energy = unpack(&mut y, k, i);
                let (e, slow) = cwrsi(n, k, i, &mut row.clone());
                assert_eq!(e, energy);
                assert_eq!(y, slow);
            }
        }
    }
}
