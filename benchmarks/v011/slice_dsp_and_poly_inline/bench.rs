const BUF_LEN: i32 = 256;
const ROUNDS: i32 = 4096;
const TAPS: usize = 8;

#[inline(always)]
fn poly3(x: i32) -> i32 {
    let xa = x as u32;
    let sq = xa.wrapping_mul(xa);
    let a = sq.wrapping_mul(17);
    let b = xa.wrapping_mul(29);
    let sum = a.wrapping_add(b);
    (sum as i32) ^ (x >> 3)
}

#[inline(always)]
fn tap_mix(acc: i32, x: i32, tap: i32) -> i32 {
    let left = (acc as u32).wrapping_mul(33);
    let right = (x as u32).wrapping_mul(13).wrapping_add(tap as u32);
    let mid = (left as i32) ^ (right as i32);
    ((mid as u32).wrapping_add((acc >> 5) as u32)) as i32
}

fn dsp_slice(s: &[i32], rounds: i32) -> i32 {
    let mut acc: i32 = 0;
    let weights: [i32; TAPS] = [3, 5, 7, 11, 13, 17, 19, 23];
    for _ in 0..rounds {
        let mut tap: i32 = 0;
        for &x in s {
            let px = poly3(x);
            for k in 0..TAPS {
                acc = tap_mix(acc, px ^ weights[k], tap);
            }
            tap = tap.wrapping_add(1);
        }
    }
    acc
}

fn main() {
    let mut buf = [0i32; BUF_LEN as usize];
    for i in 0..BUF_LEN {
        let seed = (i as u32).wrapping_mul(7).wrapping_add(3);
        buf[i as usize] = poly3((seed & 255) as i32);
    }
    let mut total = dsp_slice(&buf, ROUNDS);
    for i in 0..BUF_LEN {
        total = total.wrapping_add(poly3(buf[i as usize]));
    }
    println!("checksum = {total}");
}
