//! Парсер нелінійної мови TRIA v0.2 (.tria -> TriaGraph).

use std::collections::BTreeMap;

use crate::ir::{CryptoConfig, Edge, NodeDef, NodeOp, TriaGraph, Value};

fn strip_line_comment(raw: &str) -> &str {
    let mut in_quotes = false;
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            in_quotes = !in_quotes;
        } else if !in_quotes && i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            return &raw[..i];
        }
        i += 1;
    }
    raw
}

pub fn parse_graph(source: &str) -> Result<TriaGraph, String> {
    let mut space_name = String::new();
    let mut in_crypto = false;
    let mut crypto = CryptoConfig::default();
    let mut nodes: BTreeMap<String, NodeDef> = BTreeMap::new();
    let mut edges: Vec<Edge> = Vec::new();
    let mut max_steps: usize = 256;

    for (idx, raw) in source.lines().enumerate() {
        let line_no = idx + 1;
        let line = strip_line_comment(raw).trim();
        if line.is_empty() {
            continue;
        }

        if let Some(rest) = line.strip_prefix("space ").and_then(|s| s.strip_suffix('{')) {
            space_name = rest.trim().trim_matches('"').to_string();
            continue;
        }
        if line == "crypto {" {
            in_crypto = true;
            continue;
        }
        if line == "}" {
            if in_crypto {
                in_crypto = false;
            }
            continue;
        }

        if in_crypto {
            let mut parts = line.splitn(2, char::is_whitespace);
            let k = parts.next().unwrap_or("").trim();
            let v = parts.next().unwrap_or("").trim();
            match k {
                "slot_ms" => {
                    crypto.slot_ms = v
                        .parse()
                        .map_err(|_| format!("Рядок {}: некоректний slot_ms", line_no))?;
                }
                "max_drift_slots" => {
                    crypto.max_drift_slots = v
                        .parse()
                        .map_err(|_| format!("Рядок {}: некоректний max_drift_slots", line_no))?;
                }
                "require_3d_lock" => {
                    crypto.require_3d_lock = v == "true";
                }
                "max_steps" => {
                    max_steps = v
                        .parse()
                        .map_err(|_| format!("Рядок {}: некоректний max_steps", line_no))?;
                }
                _ => return Err(format!("Рядок {}: невідома опція crypto '{}'", line_no, k)),
            }
            continue;
        }

        if let Some(rest) = line.strip_prefix("node ") {
            let rest = rest.trim();
            let mut split = rest.splitn(2, ':');
            let name = split
                .next()
                .ok_or_else(|| format!("Рядок {}: очікувалось ім'я вузла", line_no))?
                .trim()
                .to_string();
            let expr = split
                .next()
                .ok_or_else(|| format!("Рядок {}: очікувалось `:` після '{}'", line_no, name))?
                .trim();
            let op = parse_node_op(expr, line_no)?;
            if nodes.contains_key(&name) {
                return Err(format!("Рядок {}: дублікат вузла '{}'", line_no, name));
            }
            nodes.insert(name.clone(), NodeDef { name, op });
            continue;
        }

        if line.contains("->") {
            let chain: Vec<&str> = line.split("->").map(|s| s.trim()).collect();
            if chain.len() < 2 {
                return Err(format!("Рядок {}: некоректне ребро '{}'", line_no, line));
            }
            for w in chain.windows(2) {
                edges.push(Edge {
                    from: w[0].to_string(),
                    to: w[1].to_string(),
                });
            }
            continue;
        }

        return Err(format!("Рядок {}: невідома конструкція '{}'", line_no, line));
    }

    if space_name.is_empty() {
        return Err("Відсутнє оголошення `space \"...\" { ... }`".into());
    }

    // Статична перевірка графу: усі ребра мають посилатися на оголошені вузли
    let mut in_deg: BTreeMap<String, usize> = nodes.keys().map(|k| (k.clone(), 0)).collect();
    let mut adj: BTreeMap<String, Vec<String>> = nodes.keys().map(|k| (k.clone(), Vec::new())).collect();
    for e in &edges {
        if !nodes.contains_key(&e.from) {
            return Err(format!("Ребро посилається на невідомий вузол '{}'", e.from));
        }
        if !nodes.contains_key(&e.to) {
            return Err(format!("Ребро посилається на невідомий вузол '{}'", e.to));
        }
        *in_deg.get_mut(&e.to).unwrap() += 1;
        adj.get_mut(&e.from).unwrap().push(e.to.clone());
    }

    // Алгоритм Кана: перевірка на відсутність циклів (гарантія DAG)
    let mut queue: std::collections::VecDeque<String> = in_deg
        .iter()
        .filter(|(_, &d)| d == 0)
        .map(|(k, _)| k.clone())
        .collect();
    let mut visited = 0usize;
    while let Some(u) = queue.pop_front() {
        visited += 1;
        for v in &adj[&u] {
            let deg = in_deg.get_mut(v).unwrap();
            *deg -= 1;
            if *deg == 0 {
                queue.push_back(v.clone());
            }
        }
    }
    if visited != nodes.len() {
        return Err("CYCLE_DETECTED: граф містить цикл — виконання заборонено".into());
    }

    Ok(TriaGraph {
        space_name,
        crypto,
        nodes,
        edges,
        max_steps,
    })
}

fn parse_node_op(expr: &str, line_no: usize) -> Result<NodeOp, String> {
    let open = expr
        .find('(')
        .ok_or_else(|| format!("Рядок {}: очікувались дужки у '{}'", line_no, expr))?;
    let close = expr
        .rfind(')')
        .ok_or_else(|| format!("Рядок {}: відсутня закриваюча дужка у '{}'", line_no, expr))?;
    let op_name = expr[..open].trim();
    let args = expr[open + 1..close].trim();

    match op_name {
        "const" => {
            if args.starts_with('"') && args.ends_with('"') && args.len() >= 2 {
                Ok(NodeOp::Const(Value::Str(args[1..args.len() - 1].to_string())))
            } else if args == "true" || args == "false" {
                Ok(NodeOp::Const(Value::Bool(args == "true")))
            } else if let Ok(n) = args.parse::<i64>() {
                Ok(NodeOp::Const(Value::Int(n)))
            } else {
                Err(format!("Рядок {}: некоректна константа '{}'", line_no, args))
            }
        }
        "add" => Ok(NodeOp::Add),
        "concat" => {
            let sep = args.trim_matches('"').to_string();
            Ok(NodeOp::Concat(sep))
        }
        "hash" => Ok(NodeOp::Hash),
        "gate" => {
            let mut require_non_empty = true;
            let mut max_age_ms = 5_000u64;
            for kv in split_args(args) {
                if let Some((k, v)) = kv.split_once('=') {
                    match k.trim() {
                        "non_empty" => require_non_empty = v.trim() == "true",
                        "max_age_ms" => {
                            max_age_ms = v
                                .trim()
                                .parse()
                                .map_err(|_| format!("Рядок {}: некоректний max_age_ms", line_no))?;
                        }
                        _ => {}
                    }
                }
            }
            Ok(NodeOp::Gate {
                require_non_empty,
                max_age_ms,
            })
        }
        "route" => {
            let mut label = String::new();
            let mut sig: Option<String> = None;
            let mut latency_ms = 100u64;
            let mut battery_cost = 10u64;
            for (i, item) in split_args(args).into_iter().enumerate() {
                if i == 0 && !item.contains('=') {
                    label = item.trim().trim_matches('"').to_string();
                } else if let Some((k, v)) = item.split_once('=') {
                    match k.trim() {
                        "label" => label = v.trim().trim_matches('"').to_string(),
                        "sig" => {
                            let s = v.trim().trim_matches('"').to_string();
                            if !s.is_empty() {
                                sig = Some(s);
                            }
                        }
                        "signed" => {
                            return Err(format!(
                                "Рядок {}: булеве `signed=...` заборонено у TRIA v0.3 — використовуйте криптографічний `sig=\"...\"`",
                                line_no
                            ));
                        }
                        "latency" => latency_ms = v.trim().parse().unwrap_or(100),
                        "battery" => battery_cost = v.trim().parse().unwrap_or(10),
                        _ => {}
                    }
                }
            }
            Ok(NodeOp::Route {
                label,
                sig,
                latency_ms,
                battery_cost,
            })
        }
        "select" => {
            let mut weight_latency = 10u64;
            let mut weight_battery = 5u64;
            for kv in split_args(args) {
                if let Some((k, v)) = kv.split_once('=') {
                    match k.trim() {
                        "w_latency" => weight_latency = v.trim().parse().unwrap_or(10),
                        "w_battery" => weight_battery = v.trim().parse().unwrap_or(5),
                        _ => {}
                    }
                }
            }
            Ok(NodeOp::SelectMin {
                weight_latency,
                weight_battery,
            })
        }
        "qselect" => {
            let mut weight_latency = 10u8;
            let mut weight_battery = 5u8;
            for kv in split_args(args) {
                if let Some((k, v)) = kv.split_once('=') {
                    match k.trim() {
                        "w_latency" => {
                            weight_latency = v.trim().parse::<u64>().unwrap_or(10).min(255) as u8;
                        }
                        "w_battery" => {
                            weight_battery = v.trim().parse::<u64>().unwrap_or(5).min(255) as u8;
                        }
                        _ => {}
                    }
                }
            }
            Ok(NodeOp::QSelectMin {
                weight_latency,
                weight_battery,
            })
        }
        "quant8" => Ok(NodeOp::Quant8),
        "quant4" => Ok(NodeOp::Quant4),
        "peer_emit" => Ok(NodeOp::PeerEmit),
        "peer_recv" => Ok(NodeOp::PeerRecv),
        "print" => Ok(NodeOp::Print),
        _ => Err(format!("Рядок {}: невідомий примітив вузла '{}'", line_no, op_name)),
    }
}

fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for ch in s.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                cur.push(ch);
            }
            ',' if !in_quotes => {
                if !cur.trim().is_empty() {
                    out.push(cur.trim().to_string());
                }
                cur.clear();
            }
            _ => cur.push(ch),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}
