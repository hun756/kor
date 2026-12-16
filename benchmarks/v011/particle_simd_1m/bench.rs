const PARTICLE_STEPS: i32 = 250_000;
const BENCH_SWEEPS: i32 = 48;
const LANE_MASK: i32 = 65535;
const LANE_GAIN: u32 = 1_664_525;
const LANE_XOR: u32 = 1_013_904_223;

#[inline(always)]
fn fold_lane(acc: i64, lane: i32) -> i64 {
    let wrapped = acc.wrapping_mul(31).wrapping_add(1_469_598_103);
    wrapped ^ ((lane as i64) + 1_515_870_810)
}

fn main() {
    let mut lanes: [i32; 4] = [1, 7, 11, 13];
    let mut total: i64 = 0;
    for sweep in 0..BENCH_SWEEPS {
        for step in 0..PARTICLE_STEPS {
            let lane_shift = (step as u32).wrapping_mul(LANE_GAIN).wrapping_add(LANE_XOR);
            for l in 0..4 {
                let v = (lanes[l] as u32)
                    .wrapping_mul(LANE_GAIN)
                    .wrapping_add(lane_shift);
                lanes[l] = (v & LANE_MASK as u32) as i32;
            }
            let mut sum: u32 = 0;
            for lane in lanes {
                sum = sum.wrapping_add(lane as u32);
            }
            total = fold_lane(fold_lane(total, sum as i32), sweep);
        }
    }
    println!("checksum = {total}");
}
