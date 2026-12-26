//! A team-relative performance measure. Only the badge depends on the outcome.
use super::Seat;
use zhenxin_core::{Contribution, ContributionQuality, IngestParticipant};

fn positive(x: f64) -> f64 {
    x.clamp(0.0, 1.0)
}

fn shrink(total: f64, half: f64) -> f64 {
    total / (total + half)
}

pub(super) fn score(seats: &mut [Seat<'_>], quality: ContributionQuality) {
    let towers = match quality {
        ContributionQuality::Full => true,
        ContributionQuality::WithoutTurrets => false,
        _ => return,
    };
    // Equal-sized sides, already grouped. 3v3 and 4v4 are recap only.
    let size = seats.len() / 2;
    for team in seats.chunks_exact_mut(size) {
        let sum = |field: fn(&IngestParticipant) -> i32| {
            team.iter().map(|s| f64::from(field(s.player))).sum::<f64>()
        };
        let kills = sum(|p| p.kills);
        let deaths = sum(|p| p.deaths);
        let damage = sum(|p| p.total_damage_to_champions);
        let taken = sum(|p| p.total_damage_taken);
        let gold = sum(|p| p.gold_earned);
        let turrets = if towers {
            sum(|p| p.damage_to_turrets)
        } else {
            0.0
        };
        let equal = 1.0 / team.len() as f64;
        let share = |v: i32, total: f64| {
            if total == 0.0 {
                equal
            } else {
                f64::from(v) / total
            }
        };
        let kp = |p: &IngestParticipant| {
            if kills == 0.0 {
                0.0
            } else {
                positive((f64::from(p.kills) + f64::from(p.assists)) / kills)
            }
        };
        let mean_kp = team.iter().map(|s| kp(s.player)).sum::<f64>() * equal;
        let mut total = 0.0;
        let mut best = f64::NEG_INFINITY;
        let mut worst = f64::INFINITY;
        for seat in team.iter_mut() {
            let p = seat.player;
            let participation = shrink(kills, 10.0) * ((kp(p) - mean_kp) / 0.20).clamp(-1.0, 1.0);
            let active =
                positive(kills / 10.0) * positive((kp(p) - (mean_kp - 0.20).max(0.0)) / 0.20);
            let death_share = share(p.deaths, deaths);
            let surplus = share(p.total_damage_to_champions, damage)
                - equal
                - 0.5 * (share(p.gold_earned, gold) - equal);
            let output = shrink(damage, 40000.0) * positive(surplus / 0.15);
            let frontline = shrink(taken, 40000.0)
                * positive((share(p.total_damage_taken, taken) - equal) / 0.15)
                * active
                * positive((equal + 0.15 - death_share) / 0.10);
            let tower = shrink(turrets, 2000.0)
                * positive((share(p.damage_to_turrets, turrets) - equal) / 0.30);
            let d = ((equal - death_share) / 0.12).clamp(-1.0, 1.0);
            let survival = shrink(deaths, 10.0) * (d.min(0.0) + active * d.max(0.0));
            let raw = 0.35 * participation
                + 0.35 * output.max(frontline)
                + 0.15 * tower
                + 0.15 * survival;
            best = best.max(raw);
            worst = worst.min(raw);
            total += raw;
            seat.delta.contribution = Some(Contribution {
                raw,
                participation,
                output,
                frontline,
                turrets: tower,
                survival,
                ..Default::default()
            });
        }
        let mean = total * equal;
        for seat in team {
            let c = seat.delta.contribution.as_mut().expect("scored team");
            c.score = (6.5 + 5.0 * (c.raw - mean)).clamp(1.0, 10.0);
            if best - worst >= 0.02 && c.raw == best {
                c.badge = Some(if seat.player.win { "MVP" } else { "SVP" }.into());
            }
        }
    }
}
