//! 战绩统计只取计分局。场次和胜率不因缺少某项统计而改变；缺失字段不作为零值参与平均。
use zhenxin_core::{IngestParticipant, MatchIngestPayload, PlayerStats, StatSampleCounts};

#[derive(Default)]
struct Mean {
    sum: f64,
    n: usize,
}

impl Mean {
    fn add(&mut self, value: f64) {
        self.sum += value;
        self.n += 1;
    }

    fn value(&self) -> f64 {
        self.sum / self.n.max(1) as f64
    }
}

pub fn aggregate<'a>(
    games: impl IntoIterator<Item = (&'a MatchIngestPayload, &'a IngestParticipant)>,
) -> PlayerStats {
    let mut s = PlayerStats::default();
    let [mut kills, mut deaths, mut assists, mut participation, mut damage, mut taken, mut heal, mut gold, mut cs] =
        std::array::from_fn(|_| Mean::default());
    let (mut damage_sum, mut gold_sum) = (0.0, 0.0);
    let (mut kda_actions, mut kda_deaths) = (0_i64, 0_i64);
    let mut counts = StatSampleCounts::default();
    for (game, p) in games {
        s.games_count += 1;
        s.wins += usize::from(p.win);
        let team = || game.participants.iter().filter(|a| a.team_id == p.team_id);
        // KDA 分子与分母必须取同一组战报，不能把缺少死亡数的一局当成零死亡。
        if p.capture.kills.available()
            && p.capture.assists.available()
            && p.capture.deaths.available()
            && p.kills >= 0
            && p.assists >= 0
            && p.deaths >= 0
        {
            kda_actions += i64::from(p.kills) + i64::from(p.assists);
            kda_deaths += i64::from(p.deaths);
            counts.kda += 1;
        }
        for (q, v, total, avg) in [
            (p.capture.kills, p.kills, &mut s.kills, &mut kills),
            (p.capture.deaths, p.deaths, &mut s.deaths, &mut deaths),
            (p.capture.assists, p.assists, &mut s.assists, &mut assists),
        ] {
            if q.available() && v >= 0 {
                *total += i64::from(v);
                avg.add(f64::from(v));
            }
        }
        if p.capture.assists.available()
            && p.assists >= 0
            && team().all(|a| a.capture.kills.available() && a.kills >= 0)
        {
            let total = team().map(|a| f64::from(a.kills)).sum::<f64>();
            participation.add(if total > 0.0 {
                ((f64::from(p.kills) + f64::from(p.assists)) / total).min(1.0)
            } else {
                0.0
            });
        }
        let share = |avg: &mut Mean, get: fn(&IngestParticipant) -> Option<f64>| {
            if let Some(total) = team().map(get).sum::<Option<f64>>() {
                avg.add(get(p).unwrap_or_default() / total.max(1.0));
            }
        };
        share(&mut damage, |a| {
            (a.capture.total_damage_to_champions.available() && a.total_damage_to_champions >= 0)
                .then_some(a.total_damage_to_champions as f64)
        });
        share(&mut taken, |a| {
            (a.capture.total_damage_taken.available() && a.total_damage_taken >= 0)
                .then_some(a.total_damage_taken as f64)
        });
        share(&mut heal, |a| {
            (a.capture.total_heal.available() && a.total_heal >= 0).then_some(a.total_heal as f64)
        });
        share(&mut gold, |a| {
            (a.capture.gold_earned.available() && a.gold_earned >= 0)
                .then_some(a.gold_earned as f64)
        });
        share(&mut cs, |a| {
            (a.capture.total_minions_killed.available()
                && a.capture.neutral_minions_killed.available()
                && a.total_minions_killed >= 0
                && a.neutral_minions_killed >= 0)
                .then_some(a.total_minions_killed as f64 + a.neutral_minions_killed as f64)
        });
        if p.capture.total_damage_to_champions.available()
            && p.capture.gold_earned.available()
            && p.total_damage_to_champions >= 0
            && p.gold_earned > 0
        {
            damage_sum += f64::from(p.total_damage_to_champions);
            gold_sum += f64::from(p.gold_earned);
            counts.conversion += 1;
        }
    }
    s.losses = s.games_count - s.wins;
    s.avg_kills = kills.value();
    s.avg_deaths = deaths.value();
    s.avg_assists = assists.value();
    s.kda = kda_actions as f64 / kda_deaths.max(1) as f64;
    s.win_rate = s.wins as f64 / s.games_count.max(1) as f64;
    s.avg_kill_participation = participation.value();
    s.avg_damage_share = damage.value();
    s.avg_damage_taken_share = taken.value();
    s.avg_heal_share = heal.value();
    s.avg_gold_share = gold.value();
    s.avg_cs_share = cs.value();
    if gold_sum > 0.0 {
        s.damage_conversion_rate = damage_sum / gold_sum;
    }
    s.sample_counts = Some(StatSampleCounts {
        participation: participation.n,
        damage: damage.n,
        taken: taken.n,
        heal: heal.n,
        cs: cs.n,
        gold: gold.n,
        ..counts
    });
    s
}
