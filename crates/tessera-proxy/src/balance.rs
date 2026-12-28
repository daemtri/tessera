//! Upstream state, selection, and load balancing.

use std::collections::HashSet;
use std::ops::Deref;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};

use crate::config::{HealthCheckConfig, LoadBalancerKind, UpstreamConfig};

pub(crate) struct Upstream {
    pub(crate) cfg: UpstreamConfig,
    pub(crate) index: usize,
    pub(crate) healthy: AtomicBool,
    pub(crate) failures: AtomicU32,
    pub(crate) successes: AtomicU32,
    inflight: AtomicUsize,
}

impl Upstream {
    pub(crate) fn new(cfg: UpstreamConfig, index: usize) -> Arc<Self> {
        Arc::new(Self {
            cfg,
            index,
            healthy: AtomicBool::new(true),
            failures: AtomicU32::new(0),
            successes: AtomicU32::new(0),
            inflight: AtomicUsize::new(0),
        })
    }

    pub(crate) fn is_healthy(&self) -> bool {
        self.healthy.load(Ordering::Acquire)
    }

    pub(crate) fn inflight(&self) -> usize {
        self.inflight.load(Ordering::Acquire)
    }

    /// Record one successful probe; returns true when transitioning unhealthy -> healthy.
    pub(crate) fn record_probe_success(&self, cfg: &HealthCheckConfig) -> bool {
        self.failures.store(0, Ordering::Release);
        let count = self
            .successes
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1);
        if count >= cfg.healthy_after {
            let was_healthy = self.healthy.swap(true, Ordering::AcqRel);
            !was_healthy
        } else {
            false
        }
    }

    /// Record one failed probe; returns true when transitioning healthy -> unhealthy.
    pub(crate) fn record_probe_failure(&self, cfg: &HealthCheckConfig) -> bool {
        self.successes.store(0, Ordering::Release);
        let count = self
            .failures
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1);
        if count >= cfg.unhealthy_after {
            self.healthy.swap(false, Ordering::AcqRel)
        } else {
            false
        }
    }
}

pub(crate) struct UpstreamGuard {
    upstream: Arc<Upstream>,
}

impl UpstreamGuard {
    pub(crate) fn upstream(&self) -> &Arc<Upstream> {
        &self.upstream
    }
}

impl Deref for UpstreamGuard {
    type Target = Upstream;

    fn deref(&self) -> &Self::Target {
        &self.upstream
    }
}

impl Drop for UpstreamGuard {
    fn drop(&mut self) {
        self.upstream.inflight.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(crate) struct RouteBalancer {
    upstreams: Vec<Arc<Upstream>>,
    kind: LoadBalancerKind,
    rr: AtomicU64,
    weights: Mutex<Vec<i64>>,
    rng: Mutex<StdRng>,
}

impl RouteBalancer {
    pub(crate) fn new(upstreams: Vec<UpstreamConfig>, kind: LoadBalancerKind) -> Self {
        let seed = rand::random::<u64>();
        Self::new_inner(upstreams, kind, seed)
    }

    #[cfg(test)]
    pub(crate) fn new_with_seed(
        upstreams: Vec<UpstreamConfig>,
        kind: LoadBalancerKind,
        seed: u64,
    ) -> Self {
        Self::new_inner(upstreams, kind, seed)
    }

    fn new_inner(upstreams: Vec<UpstreamConfig>, kind: LoadBalancerKind, seed: u64) -> Self {
        let count = upstreams.len();
        let upstreams = upstreams
            .into_iter()
            .enumerate()
            .map(|(index, cfg)| Upstream::new(cfg, index))
            .collect();
        Self {
            upstreams,
            kind,
            rr: AtomicU64::new(0),
            weights: Mutex::new(vec![0; count]),
            rng: Mutex::new(StdRng::seed_from_u64(seed)),
        }
    }

    pub(crate) fn upstreams(&self) -> &[Arc<Upstream>] {
        &self.upstreams
    }

    pub(crate) fn pick(&self, exclude: &HashSet<usize>) -> Option<UpstreamGuard> {
        let mut primaries = Vec::new();
        let mut backups = Vec::new();
        for upstream in &self.upstreams {
            if exclude.contains(&upstream.index) || !upstream.is_healthy() {
                continue;
            }
            if upstream.cfg.backup {
                backups.push(upstream.clone());
            } else {
                primaries.push(upstream.clone());
            }
        }
        let candidates = if primaries.is_empty() {
            backups
        } else {
            primaries
        };
        if candidates.is_empty() {
            return None;
        }

        let selected = match self.kind {
            LoadBalancerKind::RoundRobin => {
                let n = self.rr.fetch_add(1, Ordering::Relaxed);
                candidates[(n % candidates.len() as u64) as usize].clone()
            }
            LoadBalancerKind::LeastConn => {
                let start = (self.rr.fetch_add(1, Ordering::Relaxed) % candidates.len() as u64)
                    as usize;
                let mut best = candidates[start].clone();
                for offset in 1..candidates.len() {
                    let candidate = &candidates[(start + offset) % candidates.len()];
                    if candidate.inflight() < best.inflight() {
                        best = candidate.clone();
                    }
                }
                best
            }
            LoadBalancerKind::Random => {
                let total: u64 = candidates
                    .iter()
                    .map(|upstream| u64::from(upstream.cfg.weight))
                    .sum();
                let mut n = self
                    .rng
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .random_range(0..total);
                let mut chosen = candidates.last().expect("non-empty").clone();
                for candidate in &candidates {
                    let weight = u64::from(candidate.cfg.weight);
                    if n < weight {
                        chosen = candidate.clone();
                        break;
                    }
                    n -= weight;
                }
                chosen
            }
            LoadBalancerKind::WeightedRoundRobin => {
                let mut weights = self.weights.lock().unwrap_or_else(|err| err.into_inner());
                let mut total = 0i64;
                let mut selected: Option<Arc<Upstream>> = None;
                for candidate in &candidates {
                    let weight = i64::from(candidate.cfg.weight);
                    weights[candidate.index] += weight;
                    total += weight;
                    if selected
                        .as_ref()
                        .is_none_or(|best| weights[candidate.index] > weights[best.index])
                    {
                        selected = Some(candidate.clone());
                    }
                }
                let selected = selected.expect("non-empty candidates");
                weights[selected.index] -= total;
                selected
            }
        };

        selected.inflight.fetch_add(1, Ordering::AcqRel);
        Some(UpstreamGuard { upstream: selected })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{HealthCheckConfig, LoadBalancerKind};
    use std::collections::HashSet;
    use url::Url;

    fn cfg(port: u16, weight: u32, backup: bool) -> UpstreamConfig {
        UpstreamConfig {
            url: Url::parse(&format!("http://127.0.0.1:{port}")).unwrap(),
            base_path: "/".to_string(),
            weight,
            backup,
        }
    }

    fn indices(balancer: &RouteBalancer, exclude: &HashSet<usize>, n: usize) -> Vec<usize> {
        let mut out = Vec::new();
        for _ in 0..n {
            let guard = balancer.pick(exclude).expect("upstream");
            out.push(guard.index);
            drop(guard);
        }
        out
    }

    #[test]
    fn round_robin_cycles_healthy_primaries() {
        let balancer = RouteBalancer::new(
            vec![cfg(9001, 1, false), cfg(9002, 1, false), cfg(9003, 1, false)],
            LoadBalancerKind::RoundRobin,
        );
        assert_eq!(indices(&balancer, &HashSet::new(), 6), vec![0, 1, 2, 0, 1, 2]);
    }

    #[test]
    fn weighted_round_robin_is_smooth() {
        let balancer = RouteBalancer::new(
            vec![cfg(9001, 2, false), cfg(9002, 1, false)],
            LoadBalancerKind::WeightedRoundRobin,
        );
        let picked = indices(&balancer, &HashSet::new(), 6);
        assert_eq!(picked, vec![0, 1, 0, 0, 1, 0]);
        assert_eq!(picked.iter().filter(|i| **i == 0).count(), 4);
        assert_eq!(picked.iter().filter(|i| **i == 1).count(), 2);
    }

    #[test]
    fn least_conn_picks_lowest_inflight_and_ties_round_robin() {
        let balancer = RouteBalancer::new(
            vec![cfg(9001, 1, false), cfg(9002, 1, false), cfg(9003, 1, false)],
            LoadBalancerKind::LeastConn,
        );
        let first = balancer.pick(&HashSet::new()).unwrap();
        assert_eq!(first.index, 0);
        assert_eq!(first.inflight(), 1);
        let second = balancer.pick(&HashSet::new()).unwrap();
        assert_eq!(second.index, 1);
        let third = balancer.pick(&HashSet::new()).unwrap();
        assert_eq!(third.index, 2);
        drop(first);
        assert_eq!(balancer.upstreams()[0].inflight(), 0);
        let next = balancer.pick(&HashSet::new()).unwrap();
        assert_eq!(next.index, 0);
        drop(second);
        drop(third);
        drop(next);
    }

    #[test]
    fn random_respects_weights_deterministically_with_seed() {
        let balancer = RouteBalancer::new_with_seed(
            vec![cfg(9001, 1, false), cfg(9002, 3, false)],
            LoadBalancerKind::Random,
            42,
        );
        let mut counts = [0usize; 2];
        for _ in 0..4000 {
            let guard = balancer.pick(&HashSet::new()).unwrap();
            counts[guard.index] += 1;
        }
        assert!(counts[1] > counts[0], "{counts:?}");
        assert!((2600..=3400).contains(&counts[1]), "{counts:?}");
    }

    #[test]
    fn backup_used_only_when_primary_unhealthy_and_exclusion_fallback() {
        let balancer = RouteBalancer::new(
            vec![cfg(9001, 1, false), cfg(9002, 1, true)],
            LoadBalancerKind::RoundRobin,
        );
        let exclude = HashSet::new();
        assert_eq!(balancer.pick(&exclude).unwrap().index, 0);
        balancer.upstreams()[0]
            .healthy
            .store(false, Ordering::Release);
        assert_eq!(balancer.pick(&exclude).unwrap().index, 1);
        balancer.upstreams()[1]
            .healthy
            .store(false, Ordering::Release);
        assert!(balancer.pick(&exclude).is_none());
        balancer.upstreams()[0]
            .healthy
            .store(true, Ordering::Release);
        balancer.upstreams()[1]
            .healthy
            .store(true, Ordering::Release);
        let only_primary = HashSet::from([0usize]);
        assert_eq!(balancer.pick(&only_primary).unwrap().index, 1);
        let all = HashSet::from([0usize, 1usize]);
        assert!(balancer.pick(&all).is_none());
    }

    #[test]
    fn guard_drop_decrements_inflight_once() {
        let balancer = RouteBalancer::new(vec![cfg(9001, 1, false)], LoadBalancerKind::RoundRobin);
        let guard = balancer.pick(&HashSet::new()).unwrap();
        assert_eq!(balancer.upstreams()[0].inflight(), 1);
        drop(guard);
        assert_eq!(balancer.upstreams()[0].inflight(), 0);
    }

    #[test]
    fn probe_counters_transition_at_thresholds() {
        let upstream = Upstream::new(cfg(9001, 1, false), 0);
        let hc = HealthCheckConfig {
            enabled: true,
            unhealthy_after: 2,
            healthy_after: 2,
            ..HealthCheckConfig::default()
        };
        assert!(upstream.is_healthy());
        assert!(!upstream.record_probe_failure(&hc));
        assert!(upstream.is_healthy());
        assert!(upstream.record_probe_failure(&hc));
        assert!(!upstream.is_healthy());
        assert!(!upstream.record_probe_failure(&hc));
        assert!(!upstream.record_probe_success(&hc));
        assert!(!upstream.is_healthy());
        assert!(upstream.record_probe_success(&hc));
        assert!(upstream.is_healthy());
        assert!(!upstream.record_probe_success(&hc));
    }
}
