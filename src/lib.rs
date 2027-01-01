pub mod lang;
pub mod runtime;
pub mod sha256;

#[cfg(test)]
mod tests {
    use super::lang::{parse_tria, Mode};
    use super::runtime::run_app_board;

    #[test]
    fn test_parse_and_run_board() {
        let src = r#"
field QuickBoard {
  attractor {
    mode app_board
    title "Offline Bulletin"
  }
  invariants {
    max_items 1000
    require_non_empty true
  }
  potentials {
    weight_latency 10
  }
}
"#;
        let prog = parse_tria(src).unwrap();
        assert_eq!(prog.mode, Mode::AppBoard);
        let res = run_app_board(&prog, 5000);
        assert_eq!(res.ops_executed, 5000);
        assert!(res.rejected_by_invariants > 0);
        assert!(res.active_items <= 500);
    }
}
