//! Нелінійний data-driven виконавець графу TRIA v0.2.
//! Порядок оголошення вузлів у файлі НЕ впливає на виконання:
//! кожен вузол прокидається сам, щойно на його входи надійшли значення.

use std::collections::{BTreeMap, VecDeque};

use crate::crypto3d::{ct_eq, hmac_sha256};
use crate::fabric::{now_ms, PeerFabric};
use crate::ir::{NodeOp, TriaGraph, Value};
use crate::sha256::sha256;

/// Генерує криптографічний тег `sig` для маршруту (HMAC-SHA256; у продакшні замінюється на Ed25519).
pub fn sign_route_label(trust_key: &[u8], space: &str, label: &str) -> String {
    let msg = format!("{}:{}", space, label);
    let mac = hmac_sha256(trust_key, msg.as_bytes());
    mac[..16].iter().map(|b| format!("{:02x}", b)).collect()
}

/// Криптографічна перевірка підпису маршруту за сталий час (fail-closed).
pub fn verify_route_sig(trust_key: &[u8], space: &str, label: &str, sig: Option<&str>) -> bool {
    let Some(s) = sig else {
        return false;
    };
    let expected = sign_route_label(trust_key, space, label);
    let candidate = s.trim().to_ascii_lowercase();
    ct_eq(candidate.as_bytes(), expected.as_bytes())
}

#[derive(Clone, Debug)]
struct Signal {
    value: Value,
    written_ms: u64,
    route_meta: Option<(bool, u64, u64)>, // (cryptographically_verified, latency_ms, battery_cost)
}

#[derive(Debug)]
pub struct RunReport {
    pub steps_executed: usize,
    pub prints: Vec<String>,
    pub activation_order: Vec<String>,
    pub unexecuted_nodes: Vec<String>,
    pub peer_emits: usize,
    pub peer_recvs: usize,
}

pub fn execute_graph(
    graph: &TriaGraph,
    mut fabric: Option<&mut PeerFabric>,
) -> Result<RunReport, String> {
    // Ключ довіри береться з середовища TRIA_TRUST_KEY (або з PeerFabric); якщо відсутній — жоден route не пройде перевірку
    let trust_key_env = std::env::var("TRIA_TRUST_KEY").ok();

    let mut incoming_expected: BTreeMap<String, usize> = BTreeMap::new();
    let mut outgoing: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for name in graph.nodes.keys() {
        incoming_expected.insert(name.clone(), 0);
        outgoing.insert(name.clone(), Vec::new());
    }
    for e in &graph.edges {
        *incoming_expected.get_mut(&e.to).unwrap() += 1;
        outgoing.get_mut(&e.from).unwrap().push(e.to.clone());
    }

    let mut inbox: BTreeMap<String, Vec<Signal>> = BTreeMap::new();
    let mut ready: VecDeque<String> = VecDeque::new();
    for (name, &deg) in &incoming_expected {
        if deg == 0 {
            ready.push_back(name.clone());
        }
    }

    let mut steps_executed = 0usize;
    let mut prints = Vec::new();
    let mut activation_order = Vec::new();
    let mut executed_set = std::collections::HashSet::new();
    let mut peer_emits = 0usize;
    let mut peer_recvs = 0usize;

    while let Some(node_name) = ready.pop_front() {
        if steps_executed >= graph.max_steps {
            return Err(format!("BUDGET_EXCEEDED: перевищено max_steps ({})", graph.max_steps));
        }
        steps_executed += 1;

        let def = &graph.nodes[&node_name];
        let inputs = inbox.remove(&node_name).unwrap_or_default();
        let current_ms = now_ms();

        let produced: Option<Signal> = match &def.op {
            NodeOp::Const(v) => Some(Signal {
                value: v.clone(),
                written_ms: current_ms,
                route_meta: None,
            }),
            NodeOp::Route {
                label,
                sig,
                latency_ms,
                battery_cost,
            } => {
                // Справжня криптографічна перевірка підпису маршруту (fail-closed!)
                let verified = match (&trust_key_env, fabric.as_deref()) {
                    (Some(k), _) => verify_route_sig(k.as_bytes(), &graph.space_name, label, sig.as_deref()),
                    (None, Some(fab)) => verify_route_sig(&fab.crypto.master_secret, &graph.space_name, label, sig.as_deref()),
                    (None, None) => false,
                };
                Some(Signal {
                    value: Value::Str(label.clone()),
                    written_ms: current_ms,
                    route_meta: Some((verified, *latency_ms, *battery_cost)),
                })
            }
            NodeOp::Add => {
                let mut sum = 0i64;
                for s in &inputs {
                    if let Value::Int(n) = s.value {
                        sum = sum.saturating_add(n);
                    }
                }
                Some(Signal {
                    value: Value::Int(sum),
                    written_ms: current_ms,
                    route_meta: None,
                })
            }
            NodeOp::Concat(sep) => {
                let parts: Vec<String> = inputs.iter().map(|s| s.value.as_str_lossy()).collect();
                Some(Signal {
                    value: Value::Str(parts.join(sep)),
                    written_ms: current_ms,
                    route_meta: None,
                })
            }
            NodeOp::Hash => {
                let mut buf = Vec::new();
                for s in &inputs {
                    buf.extend_from_slice(&s.value.as_bytes());
                }
                let digest = sha256(&buf);
                let hex: String = digest[..8].iter().map(|b| format!("{:02x}", b)).collect();
                Some(Signal {
                    value: Value::Str(format!("sha256:{}", hex)),
                    written_ms: current_ms,
                    route_meta: None,
                })
            }
            NodeOp::Gate {
                require_non_empty,
                max_age_ms,
            } => {
                let mut passed = None;
                for s in inputs {
                    let age = current_ms.saturating_sub(s.written_ms);
                    let empty = s.value.as_str_lossy().trim().is_empty();
                    if age <= *max_age_ms && (!require_non_empty || !empty) {
                        passed = Some(s);
                        break;
                    }
                }
                passed
            }
            NodeOp::SelectMin {
                weight_latency,
                weight_battery,
            } => {
                // Fail-closed: сигнал без метаданих довіри вважається НЕПІДПИСАНИМ (false)!
                let mut best: Option<(u64, Signal)> = None;
                for s in inputs {
                    let Some((signed, lat, bat)) = s.route_meta else {
                        continue;
                    };
                    if !signed {
                        continue;
                    }
                    let energy = weight_latency
                        .saturating_mul(lat)
                        .saturating_add(weight_battery.saturating_mul(bat));
                    match &best {
                        Some((e, _)) if energy >= *e => {}
                        _ => best = Some((energy, s)),
                    }
                }
                best.map(|(e, mut sig)| {
                    sig.value = Value::Str(format!("{} (energy={})", sig.value.as_str_lossy(), e));
                    sig
                })
            }
            NodeOp::QSelectMin {
                weight_latency,
                weight_battery,
            } => {
                use crate::quant::{QPotentials, QRouteProfile};
                let qpot = QPotentials {
                    w_latency: *weight_latency,
                    w_battery: *weight_battery,
                    w_staleness: 0,
                };
                let mut best: Option<(u32, [u8; 3], Signal)> = None;
                for s in inputs {
                    let Some((signed, lat, bat)) = s.route_meta else {
                        continue;
                    };
                    if !signed {
                        continue;
                    }
                    let prof = QRouteProfile::from_raw(lat, bat, 0);
                    let energy = qpot.energy(prof);
                    match &best {
                        Some((e, _, _)) if energy >= *e => {}
                        _ => best = Some((energy, prof.to_wire(), s)),
                    }
                }
                best.map(|(e, wire, mut sig)| {
                    sig.value = Value::Str(format!(
                        "{} (q_energy={}, wire3B={:?})",
                        sig.value.as_str_lossy(),
                        e,
                        wire
                    ));
                    sig
                })
            }
            NodeOp::Quant8 | NodeOp::Quant4 => {
                use crate::quant::{QuantBlock4, QuantBlock8};
                let mut nums = Vec::new();
                for s in &inputs {
                    for tok in s.value.as_str_lossy().split(',') {
                        let t = tok.trim();
                        if !t.is_empty() {
                            let val: f32 = t
                                .parse()
                                .map_err(|_| format!("QUANT_PARSE_ERR: не число '{}'", t))?;
                            nums.push(val);
                        }
                    }
                }
                let encoded = if matches!(def.op, NodeOp::Quant8) {
                    QuantBlock8::encode(&nums)?.to_bytes()
                } else {
                    QuantBlock4::encode(&nums)?.to_bytes()
                };
                Some(Signal {
                    value: Value::Bytes(encoded),
                    written_ms: current_ms,
                    route_meta: None,
                })
            }
            NodeOp::PeerEmit => {
                if let Some(sig) = inputs.into_iter().next() {
                    if let Some(fab) = fabric.as_deref_mut() {
                        let sent = fab.emit_to_peers(&node_name, &sig.value.as_bytes())?;
                        peer_emits += sent;
                    }
                    Some(sig)
                } else {
                    None
                }
            }
            NodeOp::PeerRecv => {
                if let Some(fab) = fabric.as_deref_mut() {
                    match fab.recv_from_peer() {
                        Ok(Some((_from, w_ms, plain))) => {
                            peer_recvs += 1;
                            Some(Signal {
                                value: Value::Str(String::from_utf8_lossy(&plain).to_string()),
                                written_ms: w_ms,
                                route_meta: None,
                            })
                        }
                        Ok(None) => None,
                        Err(e) => return Err(format!("PeerRecv крипто-відмова: {}", e)),
                    }
                } else {
                    None
                }
            }
            NodeOp::Print => {
                for s in &inputs {
                    let line = format!("[{}] {}", node_name, s.value.as_str_lossy());
                    prints.push(line);
                }
                inputs.into_iter().next()
            }
        };

        activation_order.push(node_name.clone());
        executed_set.insert(node_name.clone());

        if let Some(sig) = produced {
            if let Some(targets) = outgoing.get(&node_name) {
                for dst in targets {
                    let entry = inbox.entry(dst.clone()).or_default();
                    entry.push(sig.clone());
                    if entry.len() == incoming_expected[dst] {
                        ready.push_back(dst.clone());
                    }
                }
            }
        }
    }

    let unexecuted_nodes: Vec<String> = graph
        .nodes
        .keys()
        .filter(|k| !executed_set.contains(*k))
        .cloned()
        .collect();

    Ok(RunReport {
        steps_executed,
        prints,
        activation_order,
        unexecuted_nodes,
        peer_emits,
        peer_recvs,
    })
}
