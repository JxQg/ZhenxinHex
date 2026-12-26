use super::skill::predict;
use std::collections::HashMap;
use zhenxin_core::{BalanceConstraints, BalanceMember, ScoringConfig, TeamPlan, TeamSummary};

type RecentGame = Vec<(String, i32)>;

/// `recent` contains rated games, newest first, with the same subject IDs as `members`.
/// The caller resolves identities and applies any temporary adjustments to both score and mu.
/// A 5v5 with adjustments must be marked simulated by the caller (only it knows the overrides).
pub fn balance(
    members: &[BalanceMember],
    constraints: &BalanceConstraints,
    recent: &[RecentGame],
    config: &ScoringConfig,
) -> Result<Vec<TeamPlan>, String> {
    let n = members.len();
    if !(2..=10).contains(&n) || n & 1 != 0 {
        return Err("人数必须为 2 到 10 之间的偶数".into());
    }
    let mut players: Vec<_> = members.iter().collect();
    players.sort_by_key(|m| &m.id);
    let mut bits = HashMap::new();
    for (i, m) in players.iter().enumerate() {
        if m.id.trim().is_empty() || bits.insert(m.id.as_str(), 1u16 << i).is_some() {
            return Err("成员 ID 为空或重复".into());
        }
        if !m.mu.is_finite() || !m.sigma.is_finite() || m.sigma < 0.0 {
            return Err("成员能力数据无效".into());
        }
    }
    let bit = |id: &String| {
        bits.get(id.as_str())
            .copied()
            .ok_or_else(|| format!("约束引用了不存在的成员：{id}"))
    };
    let locks = |ids: &[String]| {
        ids.iter()
            .try_fold(0u16, |mask, id| bit(id).map(|b| mask | b))
    };
    let pairs = |ids: &[(String, String)]| {
        ids.iter()
            .map(|(a, b)| Ok(bit(a)? | bit(b)?))
            .collect::<Result<Vec<u16>, String>>()
    };
    let blue_lock = locks(&constraints.locked_blue)?;
    let red_lock = locks(&constraints.locked_red)?;
    let same = pairs(&constraints.same_team)?;
    let split = pairs(&constraints.split_pairs)?;
    let costs = pair_costs(&players, recent);
    let mut plans = Vec::new();
    for mask in 0u16..(1 << n) {
        if mask.count_ones() as usize != n / 2
            || mask & blue_lock != blue_lock
            || mask & red_lock != 0
            || (blue_lock | red_lock == 0 && mask & 1 == 0)
            || same
                .iter()
                .any(|&pair| mask & pair != 0 && mask & pair != pair)
            || split
                .iter()
                .any(|&pair| pair.is_power_of_two() || (mask & pair).count_ones() != 1)
        {
            continue;
        }
        let mut sides = [Vec::new(), Vec::new()];
        for (i, &m) in players.iter().enumerate() {
            sides[usize::from(mask & (1 << i) == 0)].push(m.clone());
        }
        let [left, right] = sides;
        let blue = summary(left)?;
        let red = summary(right)?;
        let skill = |m: &BalanceMember| (m.mu, m.sigma);
        let (blue_win_prob, c) = predict(
            blue.members.iter().map(skill),
            red.members.iter().map(skill),
            config,
        );
        if !blue_win_prob.is_finite() || !c.is_finite() {
            return Err("队伍能力超出计算范围".into());
        }
        let repeat_cost = costs
            .iter()
            .filter(|(pair, _)| mask & pair == 0 || mask & pair == *pair)
            .map(|(_, cost)| cost)
            .sum();
        let plan = TeamPlan {
            blue_win_prob,
            prob_gap: (blue_win_prob - 0.5).abs(),
            score_gap: (blue.mean_score - red.mean_score).abs(),
            repeat_cost,
            simulated: n != 10,
            blue,
            red,
            ..Default::default()
        };
        plans.push(plan);
    }
    if plans.is_empty() {
        return Err("没有满足全部约束的分队方案".into());
    }
    // Exact minimum remains selectable even when rotation takes priority. Stable sorts
    // preserve the canonical ID mask for any ties, independent of input order.
    plans.sort_by(|a, b| a.prob_gap.total_cmp(&b.prob_gap));
    plans[0].most_balanced = true;
    let threshold = plans[0].prob_gap + 0.01;
    let preferred = plans.partition_point(|p| p.prob_gap <= threshold);
    plans[..preferred].sort_by(|a, b| {
        a.repeat_cost
            .cmp(&b.repeat_cost)
            .then_with(|| a.prob_gap.total_cmp(&b.prob_gap))
            .then_with(|| dispersion(a).total_cmp(&dispersion(b)))
    });
    plans[0].recommended = true;
    Ok(plans)
}

fn summary(members: Vec<BalanceMember>) -> Result<TeamSummary, String> {
    let total_score: i32 = members
        .iter()
        .map(|m| i64::from(m.score))
        .sum::<i64>()
        .try_into()
        .map_err(|_| "队伍总分超出范围")?;
    let mean_score = total_score as f64 / members.len() as f64;
    let spread = (members
        .iter()
        .map(|m| (m.score as f64 - mean_score).powi(2))
        .sum::<f64>()
        / members.len() as f64)
        .sqrt();
    Ok(TeamSummary {
        members,
        total_score,
        mean_score,
        spread,
    })
}

fn dispersion(plan: &TeamPlan) -> f64 {
    let spread = |team: &TeamSummary| {
        let n = team.members.len() as f64;
        let mean = team.members.iter().map(|m| m.mu).sum::<f64>() / n;
        (team
            .members
            .iter()
            .map(|m| (m.mu - mean).powi(2))
            .sum::<f64>()
            / n)
            .sqrt()
    };
    (spread(&plan.blue) - spread(&plan.red)).abs()
}

/// Each pair has its own ten-game clock. A game with neither participant does not age it.
fn pair_costs(players: &[&BalanceMember], recent: &[RecentGame]) -> Vec<(u16, u64)> {
    let mut costs = Vec::new();
    for (i, a) in players.iter().enumerate() {
        for (j, b) in players.iter().enumerate().take(i) {
            let mut cost = 0;
            let mut weight = 10;
            for game in recent {
                let team = |id: &str| game.iter().find(|(who, _)| who == id).map(|(_, side)| side);
                let (left, right) = (team(&a.id), team(&b.id));
                if left.is_none() && right.is_none() {
                    continue;
                }
                if left == right {
                    cost += weight;
                }
                weight -= 1;
                if weight == 0 {
                    break;
                }
            }
            costs.push(((1 << i) | (1 << j), cost));
        }
    }
    costs
}
