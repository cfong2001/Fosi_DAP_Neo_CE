//! Stock's band coefficient tables (tests/stock_coeffs.bin), read the way
//! eqfit.py's coefficient_set reads module 35.

#![allow(dead_code)]

pub const STOCK: &[u8] = include_bytes!("../stock_coeffs.bin");
pub const RATES: [u32; 5] = [11025, 22050, 32000, 44100, 48000];

/// `[b0, b1, b2, a1, a2]` of stock's band at gain index 0..25 (dB + 12).
pub fn stock(rate_set: usize, band: usize, gain: usize) -> [f64; 5] {
    if band < 10 {
        let at = rate_set * 5000 + (band * 25 + gain) * 20;
        let v: Vec<f64> = (0..5)
            .map(|i| {
                let b = &STOCK[at + 4 * i..at + 4 * i + 4];
                f64::from(i32::from_le_bytes(b.try_into().unwrap())) / f64::from(1 << 20)
            })
            .collect();
        [v[2], v[3], v[4], v[0], v[1]]
    } else {
        let at = 25000 + rate_set * 5250 + ((band - 10) * 25 + gain) * 10;
        let v: Vec<f64> = (0..5)
            .map(|i| {
                f64::from(i16::from_le_bytes([
                    STOCK[at + 2 * i],
                    STOCK[at + 2 * i + 1],
                ])) / 8192.0
            })
            .collect();
        let k = v[4];
        [k, v[2] * k, v[3] * k, v[0], v[1]]
    }
}
