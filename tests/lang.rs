use tria_core::{interp::Interp, parser::parse, value::Value};
use tria_sync::{channel::*, wire::*, Sync};

fn interp(key: Option<Vec<u8>>) -> Interp {
    let mut i = Interp::new();
    i.plugin = Some(Box::new(Sync::new(key)));
    i
}

fn run(s: &str) -> Result<Vec<String>, String> {
    let mut i = interp(Some(b"k".to_vec()));
    i.capture = Some(vec![]);
    i.run(&parse(s)?)?;
    Ok(i.capture.unwrap())
}
fn out(s: &str) -> String {
    run(s).unwrap().join("|")
}
fn pkt(v: Value) -> Packet {
    Packet { name: 1, clock: 2, sender: 3, value: v }
}

#[test]
fn basics() {
    assert_eq!(out("print(1 + 2 * 3, 7 / 2, 7 % 4, \"a\" + 1)"), "7 3.5 3 a1");
    assert_eq!(out("fn f(n) {\nif n < 2 { return n }\nreturn f(n-1) + f(n-2)\n}\nprint(f(15))"), "610");
    assert_eq!(out("let s = 0\nfor i in range(0,5) {\nif i == 3 { break }\ns = s + i\n}\nprint(s)"), "3");
    assert_eq!(out("let x = 1\nfn g() {\nlet x = 5\nx = 6\nreturn x\n}\nprint(g(), x)"), "6 1");
    assert_eq!(out("let a = 2\nif a == 1 { print(1) } else if a == 2 { print(2) } else { print(3) }"), "2");
}
#[test]
fn bytes_and_bits() {
    assert_eq!(out("let b = bytes([1, 2, 255])\nb[0] = 0xff\nb = push(b, 7)\nprint(hex(b), b[1], len(b), b == unhex(\"ff02ff07\"), type(b), b + bytes(1))"), "ff02ff07 2 4 true bytes <5 байтів: ff02ff0700>");
    assert_eq!(out("print(band(12, 10), bor(12, 10), bxor(12, 10), shl(1, 40), shr(0 - 1, 63), rotl32(0x80000001, 1))"), "8 14 6 1099511627776 1 3");
    assert_eq!(out("let b = bytes(\"їжак\")\nprint(len(b), utf8(b), utf8(slice(b, 1, 3)), find(b, \"ж\"), find(\"їжак\", \"ж\"), find(b, \"ж\", 3), find(\"abca\", \"a\", 1), contains(b, \"ак\"))"), "8 їжак nil 2 1 -1 3 true");
    assert_eq!(out("let b = int_bytes(0x0102, 4) + f64_bytes(1.5)\nprint(hex(b), read_int(b, 0, 4), read_f64(b, 4))\nlet a = bytes(2)\nlet c = a\nc[1] = 9\nprint(a, c)"), "02010000000000000000f83f 258 1.5|<2 байтів: 0000> <2 байтів: 0009>");
    for bad in ["bytes([256])", "bytes(3)[3]", "shl(1, 64)", "unhex(\"abc\")", "read_int(bytes(3), 1, 4)", "band(1.5, 1)", "find(1, 2)", "let b = bytes(1)\nb[0] = 300", "0xg", "to_json(bytes(1))"] {
        assert!(run(bad).is_err(), "{bad}");
    }
}

/// Еталони: RFC 8439 (2.8.2), RFC 4231 (2), FIPS 180; для X25519 відповіді з hromada (src/prim.ts).
#[test]
fn crypto_matches_rfc() {
    assert_eq!(out("print(hex(sha256(bytes(\"abc\"))))"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    assert_eq!(out("print(hex(hmac256(bytes(\"Jefe\"), bytes(\"what do ya want for nothing?\"))))"), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    assert_eq!(
        out("let a = bytes(range(1, 33))\nlet p = bytes(range(65, 97))\nprint(hex(x25519_public(a)))\nprint(hex(x25519(a, p)), x25519(a, x25519_public(p)) == x25519(p, x25519_public(a)))"),
        "07a37cbc142093c8b755dc1b10e86cb426374ad16aa853ed0bdfc0b2b86d1c7c|4655869c6f56387f6f3faa8e55e940d1b7e8053b10641daf0b33763efcd4a634 true"
    );
    let s = "let k = bytes(range(128, 160))\nlet n = unhex(\"070000004041424344454647\")\nlet ad = unhex(\"50515253c0c1c2c3c4c5c6c7\")\nlet t = bytes(\"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.\")\nlet c = seal(k, n, ad, t)\n";
    assert_eq!(out(&format!("{s}print(hex(slice(c, 0, 16)), hex(slice(c, len(t), len(c))), open(k, n, ad, c) == t)\nc[3] = bxor(c[3], 1)\nprint(open(k, n, ad, c))")), "d31a8d34648e60db7b86afbc53ef7ec2 1ae10b594f09e26a7e902ecbd0600691 true|nil");
    assert!(run("print(x25519(bytes(32), bytes(32)))").is_err());
    // Довжини навколо меж блоків: 64 і 512 байтів
    assert_eq!(out("let k = sha256(bytes(1))\nlet n = bytes(12)\nprint(all(range(0, 1100) |> map(i => open(k, n, bytes(i % 40), seal(k, n, bytes(i % 40), bytes(i))) == bytes(i))))"), "true");
}

#[test]
fn errors_not_panics() {
    for s in ["let = 1", ")(", "print(", "\"", "1 / 0", "x = 1", "[1][5]", "9223372036854775807 + 1", "if 1 {}", "}",
        "fn f() { return f() }\nf()", "flow a = b\nflow b = a\nprint(a)", "let a = 1 let b = 2", "?{}", "return 1",
        "let a = 1\non a { a = a + 1 }\na = 2", "99999999999999999999", "-", "collapse()"] {
        let s = s.to_string();
        let r = std::thread::Builder::new().stack_size(512 << 20).spawn(move || run(&s).map_err(|e| (s, e))).unwrap().join().unwrap();
        let (s, e) = r.expect_err("мала бути помилка");
        assert!(e.starts_with("Рядок "), "{s}: {e}");
    }
    for s in ["(", "-", "[", "if true {"] {
        let src = s.repeat(50_000);
        let t = std::thread::Builder::new().stack_size(512 << 20).spawn(move || run(&src).is_err());
        assert!(t.unwrap().join().unwrap());
    }
}
#[test]
fn flow_and_on() {
    assert_eq!(out("print(y)\nlet q = 0\nflow y = 5"), "5");
    assert_eq!(out("let a = 1\nflow b = a * 2\non b { print(b) }\na = 4\na = 4\na = 5"), "8|10");
}
#[test]
fn maybe() {
    assert_eq!(out("let d = ?{1:1, 2:1}\nprint(chance(d + d == 3))"), "0.5");
    assert_eq!(out("print(likely(?{\"a\": 1, \"b\": 9}))"), "b");
    assert!(run("if ?{true:1, false:1} { }").is_err());
    let n: i64 = out("let n = 0\nfor i in range(0, 10000) { n = n + collapse(?{1: 30, 0: 70}) }\nprint(n)").parse().unwrap();
    assert!((2700..3300).contains(&n), "{n}");
}
#[test]
fn hmac_vector() {
    let h: String = hmac(b"Jefe", b"what do ya want for nothing?").iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(h, "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
}
#[test]
fn packet_roundtrip_and_tamper() {
    for v in [Value::Nil, Value::Int(i64::MIN), Value::Int(-1), Value::Float(1.5), Value::Str("Ї".into()),
        Value::list(vec![Value::Bool(true), Value::Int(300)])] {
        let p = pkt(v);
        let b = seal(&p, b"k").unwrap();
        assert_eq!(open(&b, b"k"), Some(p));
        assert_eq!(open(&b, b"other"), None);
        for i in 0..b.len() * 8 {
            let mut x = b.clone();
            x[i / 8] ^= 1 << (i % 8);
            assert_eq!(open(&x, b"k"), None);
        }
    }
}
#[test]
fn sound_survives_noise_offset_and_other_rate() {
    let d = seal(&pkt(Value::Str("Укриття відкрито".into())), b"k").unwrap();
    let clean = modulate(&frame_bits(&d).unwrap());
    let mut r = 12345u32;
    let mut noise = || {
        r ^= r << 13;
        r ^= r >> 17;
        r ^= r << 5;
        (r as f64 / u32::MAX as f64 - 0.5) * 16000.0
    };
    let mut s: Vec<f64> = (0..777).map(|_| noise()).collect();
    s.extend(clean.iter().map(|&x| x as f64 + noise()));
    assert!(demodulate(&s, 16000.0).contains(&d));
    let n = clean.len() * 441 / 160;
    let up: Vec<f64> = (0..n).map(|i| clean[i * 160 / 441] as f64).collect();
    assert!(demodulate(&up, 44100.0).contains(&d));
}
#[test]
fn all_channels_relay_quant_and_junk() {
    let dir = std::env::temp_dir().join(format!("tria5_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = |n: &str| dir.join(n).to_str().unwrap().replace('\\', "/");
    // B слухає UDP і ретранслює звуком та світлом; C і D не мають UDP
    let b = format!("channel n = udp(\"127.0.0.1:19512\")\nchannel s = sound(\"{}\", \"{}\")\nchannel l = light(\"{}\", \"{}\")\nsync a = 0 via n, s, l\non a {{ print(a@via, len(dequant(a))) }}\nlisten(2)", f("s.wav"), f("x"), f("l"), f("x"));
    let h = std::thread::spawn(move || out(&b));
    std::thread::sleep(std::time::Duration::from_millis(300));
    std::net::UdpSocket::bind("127.0.0.1:0").unwrap().send_to(b"junk", "127.0.0.1:19512").unwrap();
    out("channel n = udp(\"127.0.0.1:19511\", \"127.0.0.1:19512\")\nsync a = 0 via n\na = quant4([1, 2, 3, 4, 5, 6, 7])\nlisten(0)");
    assert_eq!(h.join().unwrap(), "n 7");
    for (k, file) in [("sound", "s.wav"), ("light", "l")] {
        let p = format!("channel c = {k}(\"{}\", \"{}\")\nsync a = 0 via c\non a {{ print(a@via, len(dequant(a))) }}\nlisten(0)", f("x"), f(file));
        assert_eq!(out(&p), "c 7");
    }
    let _ = std::fs::remove_dir_all(dir);
}
#[test]
fn key_required() {
    let mut i = interp(None);
    assert!(i.run(&parse("channel c = light(\"a\", \"b\")\nsync x = 1 via c").unwrap()).is_err());
}

#[test]
fn universal_dimensions() {
    let res = out(
        "let x = 10\n\
         x@trust = 95\n\
         x@місто = \"Київ\"\n\
         x = 20\n\
         x = 30\n\
         print(x, x@prev, x@ver, x@trust, x@місто, len(x@history), x@time > 0)\n\
         print(x@dims)",
    );
    let lines: Vec<&str> = res.split('|').collect();
    assert_eq!(lines[0], "30 20 3 95 Київ 3 true");
    assert!(lines[1].contains("trust") && lines[1].contains("місто") && lines[1].contains("history"));

    // Read-only built-in dimensions cannot be overwritten
    for ro in ["time", "ver", "prev", "history", "dims", "from", "via"] {
        assert!(run(&format!("let x = 1\nx@{ro} = 2")).is_err(), "{ro} should be read-only");
    }

    // History is bounded to 64 entries
    assert_eq!(out("let h = 0\nfor i in range(0, 100) { h = i }\nprint(len(h@history), h@prev, h@ver)"), "64 98 101");
}

#[test]
fn first_class_quant_math() {
    let res = out(
        "let q8 = quant8([0, 10, 20, 30])\n\
         let q4 = quant4([1, 2, 3, 4])\n\
         print(len(q8), len(q4), qmin(q8), qmax(q8))\n\
         print(q8[0], q8[3], qsum(q8), qmean(q8))",
    );
    let lines: Vec<&str> = res.split('|').collect();
    assert_eq!(lines[0], "4 4 0 30");
    assert_eq!(lines[1], "0 30 60 15");

    // qdot Q8xQ8, Q4xQ4, Q8xQ4
    let d88: f64 = out("let a = quant8([1, 2, 3, 4])\nlet b = quant8([10, 20, 30, 40])\nprint(qdot(a, b))")
        .parse()
        .unwrap();
    assert!((d88 - 300.0).abs() < 0.5, "d88={d88}");

    let d44: f64 = out("let a = quant4([1, 2, 3, 4, 5])\nlet b = quant4([2, 2, 2, 2, 2])\nprint(qdot(a, b))")
        .parse()
        .unwrap();
    assert!((d44 - 30.0).abs() < 0.5, "d44={d44}");

    // Vector scaling (positive and negative) and addition
    let scaled: f64 = out("let a = quant8([0, 5, 10])\nlet b = a * -2\nprint(qmin(b) + qmax(b) + b[1])")
        .parse()
        .unwrap();
    assert!((scaled - (-30.0)).abs() < 0.5, "scaled={scaled}");

    let added: f64 = out("let a = quant8([1, 2, 3])\nlet b = quant8([4, 5, 6])\nprint(qsum(a + b))")
        .parse()
        .unwrap();
    assert!((added - 21.0).abs() < 0.5, "added={added}");

    // linspace & zeros
    assert_eq!(out("print(len(zeros(5)), len(linspace(0, 10, 11)))"), "5 11");
    assert!(run("let a = quant8([1, 2])\nlet b = quant8([1, 2, 3])\nqdot(a, b)").is_err());
}

#[test]
fn superposition_expect_and_entropy() {
    let e: f64 = out("let x = ?{ 10: 1, 20: 3 }\nprint(expect(x))").parse().unwrap();
    assert!((e - 17.5).abs() < 1e-9, "e={e}");

    let h_fair: f64 = out("let coin = ?{ 0: 1, 1: 1 }\nprint(entropy(coin))").parse().unwrap();
    assert!((h_fair - 1.0).abs() < 1e-9, "h_fair={h_fair}");

    let h_det: f64 = out("print(entropy(42))").parse().unwrap();
    assert_eq!(h_det, 0.0);
}

#[test]
fn fast_range_loop_edge_cases() {
    // Return from inside range loop + local let isolation per iteration
    assert_eq!(
        out("fn find_first(limit) {\n\
             let acc = 0\n\
             for i in range(0, limit) {\n\
               let doubled = i * 2\n\
               acc = acc + doubled\n\
               if i == 4 { return acc }\n\
             }\n\
             return -1\n\
             }\n\
             print(find_first(10), find_first(2))"),
        "20 -1"
    );
    // Empty range
    assert_eq!(out("let s = 7\nfor i in range(5, 2) { s = 99 }\nprint(s)"), "7");
}

fn big(s: &str) -> Result<Vec<String>, String> {
    let s = s.to_string();
    std::thread::Builder::new().stack_size(512 << 20).spawn(move || run(&s)).unwrap().join().unwrap()
}
#[test]
fn space_rules_ranges_shift_neighbours() {
    assert_eq!(out("space s[x, y] {\nb = a * 2\na = x * 10 + y\nc = a[x: x-1]\nn = sum(near(a))\nm = len(around(a))\n}\nprint(s.b[1,2], s.a[0..1, 0..2], s.c[1,2], s.n[1,2], s.m[0,0])"),
        "24 [0, 1, 2, 10, 11, 12] 2 48 8");
    assert_eq!(out("space s[k] {\nv = if k == \"a\" { 1 } else { 2 }\n}\nprint(s.v[\"a\"], s.v[\"b\"])\nlet l = [5,6]\nprint(l[1])"), "1 2|6");
}
#[test]
fn space_recomputes_only_dependents() {
    assert_eq!(out("let k = 1\nspace s[x] {\na = 0\nb = a + k\n}\nlet r = s.b[0..9]\nlet c = computed()\ns.a[3] = 5\nprint(s.b[0..3], computed() - c)\nk = 2\nprint(s.b[3])\nflow f = s.b[1]\non f { print(\"on\", f) }\ns.a[1] = 9"),
        "[1, 1, 1, 6] 1|7|on 11");
}
#[test]
fn space_parallel_equals_sequential() {
    let sp = "space s[x, y, t] {\nv = if t == 0 { x * 7 % 5 + y } else { (sum(near(v[t: t-1], x, y)) + v[t: t-1]) % 1000 }\n}\n";
    let par = big(&format!("{sp}print(sum(s.v[0..79, 0..79, 6]))")).unwrap();
    let seq = big(&format!("{sp}let a = 0\nfor x in range(0,80) {{\nfor y in range(0,80) {{\na = a + s.v[x, y, 6]\n}}\n}}\nprint(a)")).unwrap();
    assert_eq!(par, seq);
}
#[test]
fn space_100_dims() {
    assert_eq!(out("space g[d * 100] {\ns = 0\nn = max(near(s))\nz = len(near(s))\n}\ng.s[d7: 1, d42: 3] = 9\nprint(g.n[d7: 1, d42: 2], g.n[d7: 1, d42: 1], g.z[point(100, 0)])"), "9 0 200");
}
#[test]
fn space_errors() {
    for s in ["space s[x] {\na = a\n}\nprint(s.a[0])", "space s[x] {\na = a[x: x-1]\n}\nprint(s.a[0])", "space s[x] {\na = 1\n}\nprint(s.a[0,1])",
        "space s[x] {\na = print(1)\n}\ns.a[0]", "space s[x, x] {\n}", "space s[x] {\na = 1 / 0\n}\nprint(s.a[0..999])", "space s[] {\n}",
        "space s[d * 50] {\na = 0\nb = around(a)\n}\ns.b[d1: 0]", "let g = 0\nfn f() { g = 1 }\nspace s[x] {\na = f()\n}\ns.a[0]", "space s[x] {\na = 1\n}\ns.zz[0]",
        "space s[x] {\na = 1\n}\ns.a[1.5]", "space s[x] {\na = x\n}\nprint(s.a[0..99999999])", "space s[x] { a = if x { 1 } }"] {
        let e = big(s).expect_err(s);
        assert!(e.starts_with("Рядок "), "{e}");
    }
    assert_eq!(big("space s[t] {\na = if t == 0 { 0 } else { a[t: t-1] + 1 }\n}\nprint(s.a[9000])").unwrap(), ["9000"]);
}
#[test]
fn space_batch_matches_pointwise() {
    let sp = "let k = 3\nfn f(a) { return a * 2 }\nspace s[x, y] {\nz = 0\na = if x > 5 and y / x > 0.5 or x == 2 { f(x) + k } else if x == 0 { -1 } else { 100 / x }\nr = sum(z[x: x-2..x+2]) + len(here)\nc = if x <= 0 { y } else { c[x: x-1] + 1 }\nq = [a, r, c, max(around(z)), not (x == y)]\n}\ns.z[3, 3] = 7\n";
    let a = big(&format!("{sp}for v in s.q[0..11, 0..11] {{ print(v) }}")).unwrap();
    let b = big(&format!("{sp}for x in range(0,12) {{\nfor y in range(0,12) {{ print(s.q[x, y]) }}\n}}")).unwrap();
    assert_eq!(a.len(), 144);
    assert_eq!(a, b);
}
#[test]
fn space_sees_dims_and_quant_and_recomputes() {
    // Правило читає вимір змінної та quant; зміна виміру має скинути пораховане, зокрема з іншого потоку
    assert_eq!(
        big("let lim = 1\nlim@trust = 5\nlet q = quant8([0, 255])\nspace s[x] {\na = if x > lim@trust { 1 } else { 0 }\nb = q[1] + x\n}\nprint(sum(s.a[0..9999]), s.b[2])\nlim@trust = 9\nprint(sum(s.a[0..9999]))\nlim = 2\nprint(lim@ver)").unwrap(),
        ["9994 257", "9990", "2"]
    );
    assert!(run("let g = 1\nfn f() {\ng@t = 2\nreturn 1\n}\nspace s[x] {\na = f()\n}\nprint(s.a[0])").is_err());
}

/// Той самий текст на швидкому й на звичайному рушії.
fn both(s: &str) -> Vec<String> {
    let go = |slow: bool, s: String| {
        let run = move || {
            let mut i = interp(None);
            i.slow = slow;
            i.capture = Some(vec![]);
            i.run(&parse(&s)?)?;
            Ok::<_, String>(i.capture.unwrap())
        };
        std::thread::Builder::new().stack_size(512 << 20).spawn(run).unwrap().join().unwrap()
    };
    let (a, b) = (go(false, s.into()), go(true, s.into()));
    assert!(a == b, "рушії розійшлися:\n{s}\n{:?}\n{:?}", a.map(|a| a.join("|").chars().take(300).collect::<String>()), b.map(|a| a.join("|").chars().take(300).collect::<String>()));
    a.unwrap_or_default()
}

#[test]
fn fast_equals_slow() {
    let rules = [
        "(x * 31 + y * 17) % 100", "if x % 3 == 0 { \"a\" } else if y > x { \"b\" } else { \"c\" }", "x / 2 + y * 0.5 - 1.25", "x / y",
        "if y != 0 { x / y } else { 0 }", "if y != 0 { x % y } else { -1 }", "sum(near(z)) + z", "avg(around(z, x, y))", "max(near(w, x)) - min(near(w))",
        "if t == 0 { x % 5 } else { sum(around(r[t: t - 1], x, y)) % 7 }", "if t == 0 { z } else { avg(near(r[t: t - 1], x, y)) }",
        "if x == 0 { y } else { r[x: x - 1] + 1 }", "z[x: 3]", "z[x: x + k, y: y - 2]", "z[x: y]", "f(x, y) + k", "g(x)", "k@trust + x",
        "burst { x > 5: \"a\", y > 5: \"b\", true: \"c\" }", "burst { x > 5: x, z > 2: y }", "any(near(b)) and not b or x == y", "count(near(b))", "count(around(z, x))",
        "if b { z } else { w }", "if b { 1 } else { \"t\" }", "z + \"!\"", "if z > 2 { \"hi\" } else { \"lo\" } + \"?\"", "z == w", "z == \"q\"", "-z", "-w", "not z", "here", "max(z[x: 0..x])",
        "9223372036854775800 + x", "z * 4611686018427387904", "nil", "sum(near(n))", "[x, y]", "u + x", "?{1: 1, x: 1}", "min(w, 3)", "if x { 1 } else { 2 }", "x and true",
        "r[x: x - 1]", "x % 7 - y % 5 * 2", "if t == 0 or x < 0 { 0 } else { r[t: t - 1] + 1 }", "sum(near(z[x: 5], y))", "l[1] + x", "text(x)", "other.v[x, y]", "[1, 2, 3] |> map(x => x * 2 + y) |> sum()", "x + y |> f(3)", "if [x, y] |> filter(v => v > z) |> len() > 1 { x } else { y }", "-7 % 3 + (x - 50) % 7",
    ];
    for (i, rule) in rules.iter().enumerate() {
        let out = both(&format!(
            "let k = 3\nk@trust = 7\nlet l = [1, 2]\nlet u = 2.5\nfn f(a, b) {{ return if a > b {{ a * 2 }} else {{ b }} }}\nfn g(a) {{\nlet q = a\nreturn q + 1\n}}\n\
             space other[x, y] {{\nv = x\n}}\nspace s[x, y, t] {{\nr = {rule}\nz = (x * 7 + y * 3) % 11\nw = z / 4\nb = z > 5\nn = nil\n}}\n\
             s.z[3, 4, 0] = 50\ns.z[3, 5, 0] = -2\ns.w[2, 2, 0..3] = 1.5\ns.b[9, 9, 2] = true\n\
             print(s.r[0..69, 0..69, 2])\nprint(type(s.r[1..70, 2..70, 1][7]))\ns.r[5, 5, 2] = 1\nprint(s.r[0..69, 0..69, 2])"));
        let _ = (i, out);
        for agg in ["sum", "avg", "min", "max", "count", "any", "all"] {
            both(&format!("space s[x, y, t] {{\nr = {rule}\nz = (x * 7 + y * 3) % 11\nw = z / 4\nb = z > 5\nn = nil\n}}\nlet k = 3\nprint({agg}(s.r[1..50, -5..40, 0..1]))"));
        }
    }
    // Помилка має той самий текст незалежно від рушія
    let bad = "space s[x] {\na = 100 / (x - 77)\n}\nprint(sum(s.a[0..9999]))";
    assert!(big(bad).unwrap_err().contains("s.a[77]"));
}
/// Швидкий рушій справді вмикається, а не тихо віддає роботу повільному.
#[test]
fn fast_engine_is_used() {
    for rule in ["if (x * 31 + y) % 100 > 60 { 1 } else { 0 }", "if z > 5 { \"a\" } else { \"b\" }", "avg(near(z))", "if t == 0 { z } else { sum(around(r[t: t - 1], x, y)) % 7 }",
        "burst { z > 5: \"a\", x > 5: \"b\" }", "x / 3 + f(y)", "z[x: x - 2] + z[y: 0]"] {
        let mut i = Interp::new();
        i.capture = Some(vec![]);
        i.run(&parse(&format!("fn f(a) {{ return a * 2 }}\nspace s[x, y, t] {{\nr = {rule}\nz = (x * 7 + y) % 11\n}}\ns.z[3, 3, 0] = 9\nprint(len(s.r[0..99, 0..99, 3]), count(s.r[0..99, 0..99, 3], 1))")).unwrap()).unwrap();
        assert_eq!(i.fast_runs, 2, "{rule}");
    }
}
#[test]
fn fast_region_shapes() {
    for r in ["0..4999, 0", "0, 0..4999", "0..1, 0..2999", "-50..50, -50..50", "3..2, 0..9999", "y: 0..4999", "y: 0..99, x: 0..99"] {
        both(&format!("space s[x, y] {{\na = x * 10000 + y\nb = max(near(a))\n}}\nprint(s.a[{r}], s.b[{r}], count(s.a[{r}], 3))"));
    }
    both("space s[k, x] {\na = if k == \"q\" { x } else { -x }\n}\nprint(sum(s.a[\"q\", 0..9999]), sum(s.a[\"z\", 0..9999]))");
    both("space g[d * 100] {\ns = 0\nn = max(near(s))\n}\ng.s[d7: 1, d42: 3] = 9\nprint(g.n[d7: 0..99, d42: 0..99])");
}
#[test]
fn if_explodes_into_all_branches() {
    // Обидві гілки живі, x у кожній має саме той стан, що туди привів
    assert_eq!(out("let x = ?{1: 1, 10: 3}\nprint(if x > 5 { x * 2 } else { x - 1 })"), "?{0: 25.0%, 20: 75.0%}");
    assert_eq!(out("print(if ?{true: 1, false: 3} { \"a\" } else { \"b\" })"), "?{a: 25.0%, b: 75.0%}");
    assert_eq!(out("let x = ?{1: 1, 2: 1}\nlet y = ?{1: 1, 2: 1}\nprint(if x == y { x + y } else if x > y { \"x\" } else { \"y\" })"), "?{2: 25.0%, y: 25.0%, x: 25.0%, 4: 25.0%}");
    assert_eq!(out("print(burst { 5 > 1: \"a\", 5 > 9: \"b\", true: \"c\" })"), "[a, c]");
    assert_eq!(out("let m = ?{0: 1, 10: 1}\nspace s[x] {\na = if m + x > 10 { 1 } else { 0 }\n}\nprint(s.a[0], s.a[5])"), "?{0: 100.0%} ?{0: 50.0%, 1: 50.0%}");
    assert!(run("if ?{true: 1, false: 1} { print(1) }").is_err());
}
#[test]
fn program_has_no_top_to_bottom_order() {
    assert_eq!(out("print(c)\nlet c = a + b\nlet b = a * 2\nlet a = 5"), "15");
    assert_eq!(out("print(s.v[2], f())\nfn f() { return late }\nlet late = 7\nspace s[x] {\nv = x * m\n}\nlet m = 10"), "20 7");
    assert_eq!(out("print(sum(s.v[0..9999]))\nspace s[x] {\nv = m\n}\nlet m = 2"), "20000");
    assert_eq!(out("let n = 0\nlet r = bump()\nfn bump() {\nn = n + 1\nreturn n\n}\nprint(n, r)"), "1 1");
    assert_eq!(out("x = x + 1\nprint(x)\nlet x = 1"), "2");
    let e = run("let a = b\nlet b = a\nprint(a)").unwrap_err();
    assert!(e.contains("залежить сам від себе"), "{e}");
}
#[test]
fn pipes_and_arrows() {
    assert_eq!(out("print([3, 1, 2] |> map(x => x * 10) |> filter(x => x > 10) |> sum())"), "50");
    assert_eq!(out("fn add(a, b) { return a + b }\nlet r = 1 + 1\n  |> add(3)\n  |> text\nprint(r + \"!\")"), "5!");
    // Змінна стрілки не зачіпає однойменних глобальних, клітинок і зовнішніх стрілок
    assert_eq!(out("let x = 7\nprint([1, 2] |> map(x => [x, 5] |> map(x => x + 1) |> sum()), x)"), "[8, 9] 7");
    assert_eq!(out("space s[x] {\na = x * 2\nb = [1, 2] |> map(a => a + x) |> sum()\nc = [0, 1] |> map(d => a[x: x + d])\n}\nprint(s.b[10], s.c[3])"), "23 [6, 8]");
    assert_eq!(out("print([[1, 2], [3, 4]] |> map(p => p[1]))"), "[2, 4]");
    // Простір перераховує те, що прочитано всередині стрілки
    assert_eq!(out("space s[x] {\na = 0\nb = [0, 1] |> map(d => a[x: x + d]) |> sum()\n}\nlet r = s.b[0]\ns.a[1] = 5\nprint(r, s.b[0])"), "0 5");
    assert_eq!(out("print(sqrt(16), floor(2.7), round(2.5), abs(-3), div(7, 2), bit(5, 2), cos(0))"), "4 2 3 3 3 1 1");
    for s in ["map([1], 2)", "[1] |> f(x => x)", "5 |> map(x => x)", "[1] |> filter(x => 1)", "[1] |> map(x => x@time)", "1 |> 2", "div(1, 0)",
        "sqrt(-1)", "bit(1, 64)", "floor(1000000000000000000000.5)", "map([1], 2, x => x)", "[1] |> map(x => x, 2)"] {
        let e = run(s).expect_err(s);
        assert!(e.starts_with("Рядок "), "{s}: {e}");
    }
}
#[test]
fn arrows_keep_maybe_correlations() {
    // m + m: два незалежні кидки; m |> map(...): той самий кидок двічі
    assert_eq!(out("let m = ?{1: 1, 2: 1}\nprint(m + m)\nprint(m |> map(x => x + x))"), "?{2: 25.0%, 3: 50.0%, 4: 25.0%}|?{2: 50.0%, 4: 50.0%}");
    assert_eq!(out("let d = ?{1: 1, 2: 1, 3: 1, 4: 1}\nprint(d |> filter(x => x > 2))"), "?{3: 50.0%, 4: 50.0%}");
    assert_eq!(out("print(?{1: 1, 2: 1} |> map(x => ?{0: 1, x: 1}))"), "?{0: 50.0%, 1: 25.0%, 2: 25.0%}");
    assert!(run("?{1: 1} |> filter(x => x > 5)").is_err());
    // Стрілка всередині умови, що розгалужується на всі стани
    assert_eq!(out("let m = ?{1: 1, 5: 1}\nprint(if ([1, 2, 3] |> filter(x => x > 2) |> len()) + m > 3 { m } else { 0 })"), "?{0: 50.0%, 5: 50.0%}");
}
/// Розподіл результатів програми, останній вираз якої повертає maybe.
fn dist(s: &str) -> Vec<(i64, f64)> {
    let mut i = Interp::new();
    match i.run(&parse(s).unwrap()).unwrap() {
        Some(Value::Maybe(l)) => l.into_iter().map(|(v, p)| (if let Value::Int(n) = v { n } else { panic!("{v}") }, p)).collect(),
        v => panic!("{v:?}"),
    }
}
fn close(a: &[(i64, f64)], b: &[(i64, f64)]) {
    assert!(a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.0 == b.0 && (a.1 - b.1).abs() < 1e-9), "{a:?} != {b:?}");
}
#[test]
fn quantum_interference_and_entanglement() {
    // Амплітуди скорочуються: h двічі повертає 0. Звичайна монета, підкинута двічі, так не вміє
    close(&dist("qubits(1) |> h(0) |> h(0) |> outcomes()"), &[(0, 1.0)]);
    close(&dist("qubits(1) |> h(0) |> z(0) |> h(0) |> outcomes()"), &[(1, 1.0)]);
    assert_eq!(out("let r = qubits(2) |> h(0) |> cnot(0, 1)\nprint(r, len(r), type(r), size(r))"), "0.707|00⟩ + 0.707|11⟩ 2 qubits 66");
    assert_eq!(out("print(qubits(1, 1) |> h(0), qubits(1) |> y(0), qubits(3, 1))"), "0.707|0⟩ - 0.707|1⟩ 1.000i|1⟩ 1.000|001⟩");
    close(&dist("qubits(3) |> h(0) |> cnot(0, 1) |> cnot(1, 2) |> outcomes()"), &[(0, 0.5), (7, 0.5)]);
    close(&dist("qubits(3) |> h(0) |> cnot(0, 2) |> outcomes([2])"), &[(0, 0.5), (1, 0.5)]);
    close(&dist("qubits(3, 4) |> outcomes([2, 0])"), &[(1, 1.0)]);
    assert_eq!(out("let b = qubits(2) |> h(0) |> cnot(0, 1)\nprint(b |> outcomes() |> map(m => bit(m, 0) == bit(m, 1)) |> chance())"), "1");
    let e = |s: &str| out(&format!("print(entanglement({s}, 0))")).parse::<f64>().unwrap();
    assert!((e("qubits(2) |> h(0) |> cnot(0, 1)") - 1.0).abs() < 1e-9);
    assert!(e("qubits(2) |> h(0) |> h(1) |> s(0)").abs() < 1e-9);
}
#[test]
fn quantum_gate_identities() {
    // Кожна пара схем має дати однакові амплітуди зі стану, де всі амплітуди різні
    let start = "qubits(3) |> ry(0, 0.3) |> ry(1, 1.1) |> ry(2, 2.0) |> cnot(0, 1) |> rx(2, 0.7) |> cphase(1, 2, 0.4)";
    for (a, b) in [
        ("s(0) |> s(0)", "z(0)"), ("t(1) |> t(1)", "s(1)"), ("h(0) |> x(0) |> h(0)", "z(0)"), ("h(2) |> cnot(0, 2) |> h(2)", "cz(0, 2)"),
        ("cnot(0, 2) |> cnot(2, 0) |> cnot(0, 2)", "swap(0, 2)"), ("cphase(0, 1, pi())", "cz(0, 1)"), ("phase(0, pi() / 2)", "s(0)"),
        ("rx(1, 0.4) |> rx(1, 0.5)", "rx(1, 0.9)"), ("rz(1, 0.4) |> rz(1, -0.4)", "x(0) |> x(0)"), ("ry(1, 0.4) |> ry(1, 0.5)", "ry(1, 0.9)"),
        ("toffoli(0, 1, 2)", "h(2) |> cphase(1, 2, pi() / 2) |> cnot(0, 1) |> cphase(1, 2, -pi() / 2) |> cnot(0, 1) |> cphase(0, 2, pi() / 2) |> h(2)"),
        ("qft() |> iqft()", "x(0) |> x(0)"), ("iqft(1, 2) |> qft(1, 2)", "x(0) |> x(0)"), ("mark(k => bit(k, 0) == 1)", "z(0)"),
        ("permute(k => if bit(k, 0) == 1 { if bit(k, 1) == 1 { k - 2 } else { k + 2 } } else { k })", "cnot(0, 1)"),
        ("s(0) |> x(0) |> s(0) |> x(0) |> x(0)", "phase(0, pi() / 2) |> x(0) |> phase(0, pi() / 2)"), ("x(1) |> z(1)", "z(1) |> x(1) |> rz(1, 2 * pi())"),
    ] {
        let worst: f64 = out(&format!("let r = {start}\nlet a = r |> {a} |> amps()\nlet b = r |> {b} |> amps()\n\
            print(range(0, 8) |> map(i => max([abs(a[i][0] - b[i][0]), abs(a[i][1] - b[i][1])])) |> max())")).parse().unwrap();
        assert!(worst < 1e-12, "{a} != {b}: {worst}");
    }
    // QFT за означенням: амплітуда y дорівнює e^(2πi·x·y/8) / √8
    let worst: f64 = out("let a = qubits(3, 3) |> qft() |> amps()\n\
        print(range(0, 8) |> map(y => abs(a[y][0] - cos(2 * pi() * 3 * y / 8) / sqrt(8)) + abs(a[y][1] - sin(2 * pi() * 3 * y / 8) / sqrt(8))) |> max())").parse().unwrap();
    assert!(worst < 1e-12, "{worst}");
}
#[test]
fn quantum_measurement() {
    // Заплутані кубіти завжди збігаються, а повторне вимірювання нічого не міняє
    let s = "seed(7)\nlet ones = 0\nfor i in range(0, 2000) {\nlet a = qubits(2) |> h(0) |> cnot(0, 1) |> observe(0)\nlet b = observe(a[1], 1)\nlet c = observe(b[1], 0)\n\
        if a[0] != b[0] or a[0] != c[0] { print(\"розбіжність\") }\nones = ones + a[0]\n}\nprint(ones)";
    let n: i64 = out(s).parse().unwrap();
    assert!((880..1120).contains(&n), "{n}");
    let n: i64 = out("seed(3)\nlet r = qubits(2) |> ry(1, pi() / 3)\nprint(range(0, 4000) |> map(i => measure(r)) |> count(2))").parse().unwrap();
    assert!((880..1120).contains(&n), "{n}"); // sin²(π/6) = 1/4
    // Регістр є значенням: гейт не змінює того, що вже збережено
    assert_eq!(out("let a = qubits(1)\nlet b = x(a, 0)\nprint(a, b)"), "1.000|0⟩ 1.000|1⟩");
    assert_eq!(out("let r = qubits(13)\nfor i in range(0, 5) { r = x(r, 0) }\nprint(len(r@history), r@ver)"), "1 6");
}
#[test]
fn quantum_algorithms() {
    // Гровер: 1 стан із 256 за 12 кроків
    let p = dist("fn step(r) {\nlet q = r |> mark(k => k * k % 256 == 1 and k > 1 and k < 128)\nfor i in range(0, 8) { q = h(q, i) }\nq = q |> mark(k => k > 0)\nfor i in range(0, 8) { q = h(q, i) }\nreturn q\n}\n\
        let r = qubits(8)\nfor i in range(0, 8) { r = h(r, i) }\nfor i in range(0, 12) { r = step(r) }\noutcomes(r)");
    let best = p.iter().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
    assert!(best.0 == 127 && best.1 > 0.99, "{best:?}");
    // Шор: період 7^k mod 15 дорівнює 4, тож піки стоять на 0, 4, 8, 12
    close(&dist("fn pow7(k) {\nlet v = 1\nfor i in range(0, k) { v = v * 7 % 15 }\nreturn v\n}\n\
        let r = qubits(8, 16)\nfor i in range(0, 4) { r = h(r, i) }\n\
        r |> permute(s => if div(s, 16) < 15 { s % 16 + 16 * (div(s, 16) * pow7(s % 16) % 15) } else { s }) |> iqft(0, 4) |> outcomes([0, 1, 2, 3])"),
        &[(0, 0.25), (4, 0.25), (8, 0.25), (12, 0.25)]);
}
#[test]
fn quantum_examples() {
    let s = out(include_str!("../examples/13_entanglement.tria"));
    assert!(s.contains("заплутаність: 1 біт") && s.contains("S = 2.828"), "{s}");
    let s = out(include_str!("../examples/14_grover.tria"));
    assert!(s.contains("кроків: 25 ") && s.contains("перевірка: 417960") && s.contains("імовірність: 99.9 %"), "{s}");
    let s = out(include_str!("../examples/15_shor_period.tria"));
    assert!(s.contains("?{0: 25.0%, 4: 25.0%, 8: 25.0%, 12: 25.0%}") && s.ends_with("період: 4 множники 15: 3 5"), "{s}");
}
#[test]
fn quantum_errors_and_codec() {
    for s in ["qubits(0)", "qubits(21)", "qubits(2, 4)", "h(1, 0)", "qubits(2) |> h(2)", "qubits(2) |> h(-1)", "qubits(2) |> cnot(1, 1)", "qubits(2) |> h()", "qubits(1) |> rx(0)",
        "qubits(2) |> h(0.5)", "qubits(2) |> qft(1, 2)", "qubits(1) |> mark(k => 1)", "qubits(1) |> permute(k => 0)", "qubits(1) |> permute(k => k + 1)", "qubits(1) |> map(k => k)",
        "qubits(2) |> outcomes([0, 0])", "qubits(2) |> outcomes([])", "qubits(1) + 1", "space s[x] {\na = measure(qubits(1))\n}\ns.a[0]",
        "let r = qubits(13)\nfor i in range(0, 13) { r = h(r, i) }\noutcomes(r)"] {
        let e = run(s).expect_err(s);
        assert!(e.starts_with("Рядок "), "{s}: {e}");
    }
    // Функція користувача має перевагу над однойменним гейтом
    assert_eq!(out("fn h(a) { return a + 1 }\nprint(h(1))"), "2");
    let mut i = Interp::new();
    let v = i.run(&parse("qubits(3) |> h(0) |> ry(1, 0.3) |> t(0)").unwrap()).unwrap().unwrap();
    let mut b = vec![];
    tria_core::codec::enc(&v, &mut b, 0).unwrap();
    assert_eq!(tria_core::codec::dec(&mut &b[..], 0), Some(v));
    for bad in [&b[..b.len() - 1], &[9, 255], &[9, 63, 0], &[9, 0, 0][..], &[&[9u8, 1][..], &[0; 32]].concat()] {
        assert_eq!(tria_core::codec::dec(&mut &bad[..], 0), None);
    }
}
#[test]
fn shared_lists_keep_value_semantics() {
    assert_eq!(out("let a = [1, 2]\nlet b = a\na = push(a, 3)\nprint(a, b, a@prev)"), "[1, 2, 3] [1, 2] [1, 2]");
    assert_eq!(out("fn f() {\nlet a = [1]\nlet b = a\na = push(a, 2)\na = push(a, a)\na = push(a, b)\nreturn [a, b]\n}\nprint(f())"), "[[1, 2, [1, 2], [1]], [1]]");
    assert_eq!(out("fn push(l, v) { return 7 }\nfn f() {\nlet a = [1]\na = push(a, 2)\nreturn a\n}\nprint(f())"), "7");
    // Читання елемента в правилі простору так само створює залежність
    assert_eq!(out("let l = [1, 2]\nspace s[x] {\na = l[x]\n}\nprint(s.a[1])\nl = [5, 6]\nprint(s.a[1])"), "2|6");
    assert_eq!(out("let i = 1\nflow l = [i, i * 2]\nprint(l[1], [[1, 2], [3, 4]][1][0])\nprint(quant8([0, 255])[1])"), "2 3|255");
    for s in ["[1][-1]", "let l = [1]\nl[1]", "let l = [1]\nl[\"a\"]", "let l = 5\nl[0]"] {
        assert!(run(s).is_err(), "{s}");
    }
    // Мільйони рівнів вкладення переповнили б стек; тепер це звичайна помилка
    for s in ["let l = [1]\nfor i in range(0, 2000) { l = [l] }", "fn f() {\nlet l = [1]\nfor i in range(0, 2000) { l = push([], l) }\n}\nf()",
        "fn f() {\nlet l = [1]\nfor i in range(0, 2000) {\nlet k = []\nk = push(k, l)\nl = k\n}\n}\nf()",
        "let l = [1]\nfor i in range(0, 2000) { l = [0] |> map(x => l) }"] {
        assert!(run(s).unwrap_err().contains("вкладені глибше"), "{s}");
    }
}
#[test]
fn big_maybe_merges_like_small() {
    assert_eq!(out("let m = range(0, 40) |> sum()\nprint(?{1: 1} |> map(x => x))"), "?{1: 100.0%}");
    let many: Vec<(Value, f64)> = (0..4000).map(|i| (if i % 2 == 0 { Value::Int(i % 10) } else { Value::Str((i % 10).to_string()) }, 1.0)).collect();
    let Value::Maybe(l) = Value::maybe(many).unwrap() else { panic!() };
    assert!(l.len() == 10 && l.iter().all(|x| (x.1 - 0.1).abs() < 1e-9));
    let zero: Vec<(Value, f64)> = (0..40).map(|i| (Value::Float(if i % 2 == 0 { 0.0 } else { -0.0 }), 1.0)).collect();
    let Value::Maybe(l) = Value::maybe(zero).unwrap() else { panic!() };
    assert_eq!(l.len(), 1);
}
/// Результат і кількість паралельних розходжень.
fn spread(s: &str, slow: bool) -> (Result<Vec<String>, String>, usize) {
    let s = s.to_string();
    let run = move || {
        let mut i = Interp::new();
        i.slow = slow;
        i.capture = Some(vec![]);
        let r = i.run(&parse(&s).unwrap());
        (r.map(|_| i.capture.unwrap()), i.spreads)
    };
    std::thread::Builder::new().stack_size(512 << 20).spawn(run).unwrap().join().unwrap()
}
#[test]
fn arrows_spread_over_cores() {
    let many = std::thread::available_parallelism().map_or(1, |n| n.get()) > 1;
    let work = "let k = 3\nfn work(n) {\nlet a = 0\nfor i in range(0, 300) { a = (a * 31 + i * n + k) % 1009 }\nreturn a\n}\n";
    for (s, pure) in [
        ("print(range(0, 2000) |> map(x => work(x)))", true),
        ("print(range(0, 2000) |> filter(x => work(x) % 2 == 0))", true),
        ("fn go(p) {\nlet q = p\nreturn range(0, 2000) |> map(x => work(x + q))\n}\nprint(go(5))", true),
        ("print(qubits(11) |> mark(x => work(x) > 500) |> h(3))", true),
        ("print(qubits(11, 5) |> permute(x => (x + work(1)) % 2048))", true),
        // Зміна назовні, випадковість, друк і простір: звичайний порядок, той самий результат
        ("let n = 0\nfn step(x) {\nn = n + work(x)\nreturn n\n}\nprint(range(0, 2000) |> map(x => step(x)), n@ver)", false),
        ("seed(1)\nprint(range(0, 2000) |> map(x => work(x) + collapse(?{0: 1, 1: 1})))", false),
        ("range(0, 2000) |> map(x => if work(x) == 7 { print(x) } else { 0 })", false),
        ("space s[x] {\na = x * 2\n}\nprint(range(0, 2000) |> map(x => work(x) + s.a[x]), computed())", false),
        ("print(range(0, 2000) |> map(x => 1 / (1999 - x) + work(x)))", false),
        // Без першої зміни решта чекала б вічно: помічники мають зупинитися
        ("let go = false\nfn wait(x) {\nif x < 600 { return work(x) }\nif x == 600 { go = true }\nwhile not go { let z = 1 }\nreturn x\n}\nprint(range(0, 2000) |> map(x => wait(x)) |> sum())", false),
    ] {
        let s = format!("{work}{s}");
        let (a, n) = spread(&s, false);
        let (b, zero) = spread(&s, true);
        assert!(a == b, "{s}");
        assert_eq!((n > 0, zero), (pure && many, 0), "{s}");
    }
}
#[test]
fn threaded_gates_match_definition() {
    // 2^17 станів уже ділиться між потоками; кубіти з обох країв проходять різними шляхами поділу
    for q in [0, 1, 13, 15, 16] {
        let c = (q + 5) % 17;
        let s = format!("let r = qubits(17, 1) |> h({q}) |> h({c}) |> cphase({q}, {c}, 1) |> cnot({c}, {q}) |> cnot({c}, {q}) |> cphase({c}, {q}, -1) |> t({q}) |> phase({q}, -pi() / 4) |> h({q}) |> h({c})\nr |> outcomes()");
        close(&dist(&s), &[(1, 1.0)]);
    }
}
#[test]
fn maps_and_paths() {
    assert_eq!(out("let u = {name: \"Олег\", age: 30, tags: [1, 2]}\nprint(u.name, u[\"age\"], u.tags[1], len(u), type(u))\nprint(u)"), "Олег 30 2 3 map|{age: 30, name: Олег, tags: [1, 2]}");
    assert_eq!(out("let u = {a: {b: [1, {c: 5}]}}\nlet old = u\nu.a.b[1].c = 7\nu.a.d = 8\nu[\"x\"] = 9\nprint(u)\nprint(old, u@ver)"), "{a: {b: [1, {c: 7}], d: 8}, x: 9}|{a: {b: [1, {c: 5}]}} 4");
    assert_eq!(out("let l = [1, 2, 3]\nl[1] = 20\nprint(l, l@prev)\nlet k = \"dyn\"\nprint({(k): 1, \"два слова\": 2})"), "[1, 20, 3] [1, 2, 3]|{dyn: 1, два слова: 2}");
    assert_eq!(out("let m = {b: 1, a: 2}\nprint(keys(m), values(m), has(m, \"a\"), get(m, \"z\", 0), remove(m, \"a\"), m + {a: 5, c: 6})\nfor k in m { print(k) }"), "[a, b] [2, 1] true 0 {b: 1} {a: 5, b: 1, c: 6}|a|b");
    assert_eq!(out("let l = [{n: 2}, {n: 1}]\nprint(l |> map(x => x.n) |> sum(), l[0].n, l |> map(x => {n: x.n + 1}), {} == {}, l |> filter(x => x.n > 1) |> len())"), "3 2 [{n: 3}, {n: 2}] true 1");
    // Словник у змінній, оголошеній нижче, у правилі простору та в on
    assert_eq!(out("print(cfg.lim.max[0])\nlet cfg = {lim: {max: [4]}}\nspace s[x] {\na = x + cfg.lim.max[0]\n}\nprint(s.a[1])\non cfg { print(\"on\") }\ncfg.lim.max[0] = 10\nprint(s.a[1], sum(s.a[0..9999]))"), "4|5|on|11 50095000");
    for s in ["let m = {a: 1}\nm.b", "let m = {a: 1}\nm.b.c = 1", "let l = [1]\nl[1] = 2", "let l = [1]\nl[-1] = 2", "{1: 2}", "let m = {a: 1}\nm[0]", "let x = 1\nx.y = 2", "zz.y = 1", "zz.y[0]",
        "flow f = {a: 1}\nf.a = 2", "let m = {}\nfor i in range(0, 2000) { m = {m: m} }", "1.x", "user.f(1)", "let m = {a: 1}\nspace s[x] {\na = f()\n}\nfn f() {\nm.a = 2\nreturn 1\n}\ns.a[0]"] {
        let e = run(s).expect_err(s);
        assert!(e.starts_with("Рядок "), "{s}: {e}");
    }
    let mut b = vec![];
    let v = Value::map(vec![("ключ".into(), Value::list(vec![Value::Int(1), Value::map(vec![])]))]);
    tria_core::codec::enc(&v, &mut b, 0).unwrap();
    assert_eq!(tria_core::codec::dec(&mut &b[..], 0), Some(v));
    assert_eq!(tria_core::codec::dec(&mut &b[..b.len() - 1], 0), None);
}
#[test]
fn json_roundtrip_and_errors() {
    use tria_core::json::{read, write};
    for s in [r#"{"a":[1,-2.5,1e300,true,null],"б":{"x":"\"\\\n\u0001"}}"#, "[]", "{}", "0", "2.0", "-9223372036854775808"] {
        let v = read(s).unwrap();
        let mut o = String::new();
        write(&v, &mut o).unwrap();
        assert_eq!(read(&o).unwrap(), v, "{s}");
    }
    assert_eq!(read(r#" "\ud83d\ude00\u0407\/" "#).unwrap(), Value::Str("😀Ї/".into()));
    assert_eq!(read("99999999999999999999").unwrap(), Value::Float(1e20));
    for s in ["", "[1,]", "{\"a\"}", "{a:1}", "01", "1.", "-", "1e", "\"", "\"\\", "\"\\u12", "\"\\ud800\"", "\"\\ud800\\u0041\"", "[1] 2", "nul", "1e999", "\"\n\"", "{\"a\":1,}"] {
        assert!(read(s).is_err(), "{s}");
    }
    assert!(read(&"[".repeat(100_000)).is_err());
    assert!(write(&Value::Float(f64::NAN), &mut String::new()).is_err());
    assert_eq!(out("let d = from_json(\"{\\\"n\\\": [1, 2]}\")\nd.n[0] = 5\nprint(to_json(d))"), "{\"n\":[5,2]}");
}
#[test]
fn text_functions() {
    assert_eq!(out("print(split(\"a,b,,c\", \",\"), trim(\"  х \") + \"|\", upper(\"їжак\"), lower(\"ЇЖАК\"), replace(\"aXbX\", \"X\", \"-\"))"), "[a, b, , c] х| ЇЖАК їжак a-b-");
    assert_eq!(out("print(num(\" 42 \"), num(\"1.5\"), num(\"abc\"), num(7), contains(\"привіт\", \"иві\"), contains([1, 2], 2), slice(\"привіт\", 1, 3), slice([1, 2, 3], 1, 9))"), "42 1.5 nil 7 true true ри [2, 3]");
    assert_eq!(out("print(sort([3, 1.5, 2]), sort([\"б\", \"а\"]), sort([]))"), "[1.5, 2, 3] [а, б] []");
    for s in ["sort([1, \"a\"])", "split(\"a\", \"\")", "slice(\"a\", 2, 1)", "slice(\"a\", -1, 1)"] {
        assert!(run(s).is_err(), "{s}");
    }
}
/// Функції на швидкому виконавці дають те саме, що й звичайний шлях, включно з помилками.
#[test]
fn compiled_functions_equal_interpreted() {
    let fns = [
        "fn f(n) {\nif n < 2 { return n }\nreturn f(n - 1) + f(n - 2)\n}", "fn f(n) {\nlet a = 0\nfor i in range(0, n) {\nif i == 7 { break }\nlet b = i * 2\na = a + b\n}\nreturn a\n}",
        "fn f(n) {\nlet l = []\nlet i = 0\nwhile i < n {\nl = push(l, i * i)\ni = i + 1\n}\nl[0] = \"z\"\nreturn [l, len(l), sum(slice(l, 1, 99))]\n}",
        "fn f(n) {\nlet x = 1\nif n > 3 {\nlet x = 2\nx = x + 5\n}\nlet x = x + 10\nreturn x\n}", "fn f(n) { let q = n }", "fn f(n) { return g }", "fn f(n) { return late + n }",
        "fn f(n) { return 100 / (n - 5) }", "fn f(n) { return 9223372036854775800 + n * 2 }", "fn f(n) { return -n % 3 + n / 4 - 0.5 }", "fn f(n) { return [1, 2, 3][n] }",
        "fn f(n) { return if n > 4 and 10 / n > 1 or n == 2 { \"a\" + n } else { nil } }", "fn f(n) { return n and true }", "fn f(n) {\nif n { return 1 }\n}", "fn f(n) { return f(n + 1) }",
        "fn f(n) {\nlet m = {a: [n], b: {c: 1}}\nm.a[0] = n + 1\nm.b.c = m.a[0] * 2\nlet s = \"\"\nfor k in m { s = s + k }\nreturn [m, s, has(m, \"a\"), m.b.c]\n}",
        "fn f(n) { return h(n, 1) + h(n) }\nfn h(a, b) { return a }", "fn f(n) { return h(n, 1) }\nfn h(a, b) {\nif a == 0 { return b }\nreturn f(a - 1) + 1\n}", "fn f(n) {\nlet m = ?{1: 1, n: 1}\nreturn m + n\n}",
        "fn f(n) { return u + n }", "fn f(n) { return if u > n { 1 } else { 2 } }", "fn f(n) {\ng = g + n\nreturn g\n}", "fn f(n) { return sqrt(n - 5) }", "fn f(n) { return x(n) }\nfn x(n) { break }",
        "fn f(n) {\nlet a = [1, 2]\nlet b = a\na = push(a, a)\na[0] = b\nreturn [a, b]\n}", "fn f(n) { return s.a[n] + 1 }", "fn f(n) { return zz }", "fn f(n) { return l[n] + l[0] }", "fn f(n) { return 1.5 * n > 4.5 == (n * 1.0 >= 4) }",
        "fn f(n) {\nlet t = 0\nfor v in [1, 2.5, n] { t = t + v }\nreturn t\n}", "fn f(n) { return not (n == 2) != true }", "fn f(n) { return [n, 1, 2] |> map(x => [x, n] |> map(y => y + x)) |> len() }",
        "fn f(n) {\nlet x = 9\nlet l = [1, 2, 3] |> filter(x => x > n) |> map(x => x * 10 + n)\nreturn [l, x]\n}", "fn f(n) { return [1, 2] |> filter(x => n) }", "fn f(n) { return ?{1: 1, 5: 1} |> map(x => x + n) }",
        "fn f(n) {\nif n == 5 { fail(\"п'ять: \" + n) }\nreturn n\n}", "fn f(n) { return try { h(n) } else e { e + \"!\" } }\nfn h(n) { return 10 / (n - 3) }", "fn f(n) {\ntry {\nlet q = [1][n]\nreturn q\n} else e { return e }\n}",
        "fn f(n) { return [3, n, 1] |> sort(x => 0 - x) }", "fn f(n) { return len(n) }", "fn f(n) { return len(\"їжак\") + n }",
        "fn f(n) { return [band(n, 6), bor(n, 8), bxor(n, -1), shl(1, n), shr(-1, n), rotl32(0xf0000001, n)] }", "fn f(n) {\nlet b = bytes(4)\nb[1] = n * 50\nlet c = b + bytes(\"ї\")\nb[0] = 1\nreturn [b, c, find(c, \"ї\"), slice(c, 1, n), c[n]]\n}",
        "fn f(n) {\nlet b = bytes(range(0, 200))\nlet t = 0\nlet w = [0, 0.5, 3]\nfor i in range(0, 200) {\nt = band(t * 31 + b[i] + n, 0xffff)\nw[i % 3] = w[i % 3] + t\n}\nreturn [t, w]\n}",
        "fn f(n) {\nlet l = []\nfor i in range(0, 90) { l = push(l, if i == 80 { \"x\" } else { i * n }) }\nlet t = 0\nlet i = 0\nwhile i < len(l) {\nt = t + l[i]\ni = i + 1\n}\nreturn t\n}", "fn f(n) {\nlet a = [n]\na = g1(a, a)\nlet b = a\na = g1(a, 7)\nreturn [a, b]\n}\nfn g1(l, v) { return push(l, v) }",
        "fn f(n) { return [split(\" a  b\\r\\n\" + n), lower(bytes(\"AЇ\")), hex(sha256(bytes(\"\" + n)))] }",
    ];
    for body in fns {
        for call in ["f(0)", "f(3)", "f(5)", "f(12)", "f(2.5)", "f(\"q\")", "range(0, 20) |> map(v => f(v))"] {
            let src = format!("{body}\nlet g = 4\nlet u = ?{{1: 1, 9: 1}}\nlet l = [5, 6]\nspace s[x] {{\na = x * 3\n}}\nprint({call}, g)\nprint({call}, g)\nlet late = 2");
            let go = |slow: bool| {
                let src = src.clone();
                let run = move || {
                    let mut i = Interp::new();
                    i.slow = slow;
                    i.capture = Some(vec![]);
                    let r = i.run(&parse(&src).unwrap()).map(|_| ());
                    (r, i.capture.unwrap())
                };
                std::thread::Builder::new().stack_size(512 << 20).spawn(run).unwrap().join().unwrap()
            };
            assert_eq!(go(false), go(true), "{src}");
        }
    }
}
#[test]
fn modules() {
    use std::collections::HashMap;
    let files: HashMap<&str, &str> = HashMap::from([
        ("geo", "let scale = 2\nlet hits = 0\nlet cfg = {deep: [7, 8]}\nfn area(w, h) {\nhits = hits + 1\nreturn mul(w, h) * scale\n}\nfn mul(a, b) { return a * b }\nspace grid[x, y] {\nv = x * scale + bump\nbump = y\n}\nfn param(scale) {\nlet hits = scale\nhits = hits + 1\nreturn hits\n}\nfn arrow() { return [1, 2] |> map(scale => scale + 1) }"),
        ("top", "import \"geo\" as g\nfn twice(w) { return g.area(w, 1) + g.area(w, 1) }\nfn hits() { return g.hits }"),
        ("a", "import \"b\" as b"), ("b", "import \"a\" as a"), ("broken", "let = 1"), ("fails", "fn f() {\nreturn 1 / 0\n}"), ("nested", "import \"broken\" as q"),
    ]);
    let go = |s: &str| -> Result<String, String> {
        let p = tria_core::modules::Linker::default().link(&parse(s)?, None, &mut |_, f| {
            files.get(f).map(|t| (f.to_string(), t.to_string())).ok_or(format!("немає {f}"))
        })?;
        let mut i = Interp::new();
        i.capture = Some(vec![]);
        i.run(&p)?;
        Ok(i.capture.unwrap().join("|"))
    };
    // Однакові імена в різних файлах не заважають одне одному
    assert_eq!(go("import \"geo\" as geo\nlet scale = 100\nfn mul(a, b) { return 0 }\nprint(geo.area(3, 4), geo.scale, scale, geo.hits, mul(1, 1))").unwrap(), "24 2 100 1 0");
    assert_eq!(go("import \"geo\" as geo\nprint(geo.grid.v[3, 1], sum(geo.grid.v[0..99, 0..99]), geo.cfg.deep[1], geo.cfg.deep, geo.param(5), geo.arrow())").unwrap(), "7 1485000 8 [7, 8] 6 [2, 3]");
    // Модуль, імпортований двома шляхами, один
    assert_eq!(go("import \"geo\" as x\nimport \"top\" as top\nprint(top.twice(5), x.hits, top.hits())").unwrap(), "20 2 2");
    assert_eq!(go("import \"geo\" as geo\nfn f(geo) { return geo.w }\nprint(f({w: 5}))\non n { print(geo.area(1, n)) }\nlet n = 1\nn = 3").unwrap(), "5|6");
    for (s, want) in [("import \"a\" as a", "по колу"), ("import \"zz\" as z", "немає zz"), ("import \"broken\" as b", "(broken)"), ("import \"nested\" as b", "(broken)"), ("import \"geo\" as geo\nprint(geo.nope)", "немає змінної"),
        ("import \"geo\" as geo\nprint(geo.nope())", "немає функції"), ("import \"geo\" as geo\ngeo.scale = 5", "належить модулю"), ("import \"geo\" as geo\ngeo.cfg.deep[0] = 5", "належить модулю"), ("import \"geo\" as geo\nlet geo = 1", "зайняте"),
        ("import \"fails\" as f\nf.f()", "Рядок 2 (fails): ділення"), ("import \"geo\" as geo\nprint(geo)", "є модулем"), ("import \"geo\" as g\nimport \"top\" as g", "інший модуль")] {
        let e = go(s).expect_err(s);
        assert!(e.starts_with("Рядок ") && e.contains(want), "{s}: {e}");
    }
    assert!(run("import \"geo\" as geo").is_err());
}
#[test]
fn global_change_keeps_unrelated_cells() {
    let base = "let k = 1\nlet q = 1\nspace s[x] {\nheavy = x * q\na = heavy + k\nb = a * 2\n}\nlet r = s.b[0..99]\nlet c = computed()\n";
    // heavy не читає k, тож перераховуються лише a і b
    assert_eq!(out(&format!("{base}k = 5\nprint(sum(s.b[0..99]), computed() - c)")), "10900 200");
    assert_eq!(out(&format!("{base}q = 2\nprint(sum(s.b[0..99]), computed() - c)")), "20000 300");
    assert_eq!(out(&format!("{base}k = 5\nlet w = s.b[0..99]\ns.heavy[3] = 0\nk = 6\nprint(s.b[3], s.b[4])")), "12 20");
    assert_eq!(out("let k = 1\nspace p[x] {\nv = k\n}\nspace s[x] {\na = p.v[x]\n}\nprint(s.a[0])\nk = 2\nprint(s.a[0])"), "1|2");
}
#[test]
fn streamed_folds_equal_stored() {
    let sp = "space s[x, y] {\ni = (x * 31 + y * 17) % 100 - 50\nf = i / 7\nb = i > 0\nt = if b { \"a\" } else { \"b\" }\nn = if b { nil } else { i }\nm = if x > 50 { i } else { f }\nbig = 9223372036854775800 - x\nk = 2.5\nh = if b { i / 2 } else { 0 }\ng = if x < 150 { i } else { f }\ne = if x < 150 { f } else { i }\no = if b { nil } else { if x > 9 { i } else { f } }\nr = if b { big } else { f }\n}\n";
    for c in ["i", "f", "b", "t", "n", "m", "big", "k", "h", "g", "e", "o", "r"] {
        for f in ["sum", "avg", "min", "max", "count", "any", "all"] {
            both(&format!("{sp}print({f}(s.{c}[0..299, 0..199]))"));
        }
        both(&format!("{sp}print(count(s.{c}[0..299, 0..199], 3), count(s.{c}[0..299, 0..199], \"a\"))"));
    }
    assert_eq!(out(&format!("{sp}let n = 0\nfn bump() {{\nn = n + 1\nreturn 3\n}}\nlet c = count(s.m[0..299, 0..199], bump())\nprint(n)")), "1");
}
#[test]
fn programs_with_files_modules_and_args() {
    let dir = std::env::temp_dir().join(format!("tria_prog_{}", std::process::id()));
    std::fs::create_dir_all(dir.join("app/lib")).unwrap();
    let put = |n: &str, s: &str| std::fs::write(dir.join(n), s).unwrap();
    put("outside.tria", "let secret = 1");
    put("app/lib/store.tria", "import \"names.tria\" as names\nfn save(path, l) { write_file(path, to_json({users: l |> map(u => u + {name: names.nice(u.name)})})) }\nfn load(path) { return from_json(read_file(path)).users }");
    put("app/lib/names.tria", "fn nice(s) { return upper(slice(s, 0, 1)) + lower(slice(s, 1, 99)) }");
    put("app/main.tria", "import \"lib/store.tria\" as store\nlet path = args()[0]\nstore.save(path, [{name: \"оЛЕГ\", age: num(args()[1])}])\nlet u = store.load(path)[0]\nprint(u.name, u.age + 1, file_exists(path))");
    put("app/escape.tria", "import \"../outside.tria\" as o\nprint(o.secret)");
    put("app/calc.tria", "import \"lib/names.tria\" as n\nprint(n.nice(\"аБВ\"), args())");
    put("app/read.tria", "print(read_file(\"main.tria\"))");
    let tria = |a: &[&str]| {
        let o = std::process::Command::new(env!("CARGO_BIN_EXE_tria")).args(a).current_dir(dir.join("app")).output().unwrap();
        (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).trim().to_string())
    };
    assert_eq!(tria(&["run", "main.tria", "out.json", "41"]), (0, "Олег 42 true".into()));
    assert_eq!(tria(&["check", "main.tria"]), (0, "OK".into()));
    assert_eq!(tria(&["run", "escape.tria"]), (0, "1".into()));
    assert_eq!(tria(&["run", "--safe", "calc.tria", "--mem", "x"]), (0, "Абв [--mem, x]".into()));
    for f in ["escape.tria", "read.tria", "main.tria"] {
        let (c, o) = tria(&["run", "--safe", f, "never.json", "1"]);
        assert!(c == 1 && o.contains("--safe"), "{f}: {c} {o}");
    }
    assert!(!dir.join("app/never.json").exists());
    let example = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/16_app/main.tria");
    let (c, o) = tria(&["run", "--safe", example]);
    assert!(c == 0 && o.contains("найбільше: Київ") && o.ends_with(r#"{"cities":["Київ","Львів"],"rows":3,"total":415.5}"#), "{c} {o}");
    let _ = std::fs::remove_dir_all(dir);
}
#[test]
fn errors_can_be_caught() {
    assert_eq!(out("let r = try { 1 / 0 } else e { \"було: \" + e }\nprint(r, try { 5 } else { 6 }, try { zz } else { 7 })"), "було: ділення на нуль 5 7");
    assert_eq!(out("fn deep(n) {\nif n == 0 { fail(\"дно\") }\nlet q = [1] |> map(x => deep(n - 1))\nreturn q\n}\ntry {\nprint(\"a\")\ndeep(5)\nprint(\"ні\")\n} else err {\nprint(err, len(err))\n}\nlet k = 1\nprint(k)"), "a|дно 3|1");
    // return, break і зміни всередині try працюють як звичайно; зроблене до помилки лишається
    assert_eq!(out("let n = 0\nfn f() {\nfor i in range(0, 9) {\ntry {\nn = n + 1\nif i == 3 { break }\nif i % 2 == 0 { fail(i) }\n} else { n = n + 10 }\n}\ntry { return n } else { return -1 }\n}\nprint(f())"), "24");
    assert_eq!(out("let e = 1\nprint(try { fail(\"x\") } else e { [1] |> map(v => e + v) }, e)\nprint(try { try { fail(1) } else e { fail(e + 1) } } else e { e })"), "[x1] 1|11");
    // Змінна, яку не вдалося обчислити, лишається оголошеною
    assert_eq!(out("let ok = false\nprint(try { v } else { \"рано\" })\nok = true\nprint(v)\nlet v = if ok { 5 } else { [][0] }"), "рано|5");
    // Простір не падає через `let`, до якого правило не дійшло, а причина завжди та сама
    let late = "let go = false\nspace s[x] {\na = if go { bad + worse } else { x + k }\nb = worse + bad\n}\nprint(s.a[0..2], sum(s.a[0..9999]))\nprint(try { s.b[0..2] } else e { e })\nlet worse = if go { 1 } else { [][0] }\nlet bad = if go { 1 } else { 1 / 0 }\nlet k = 1";
    for _ in 0..8 {
        let mut i = interp(None);
        i.capture = Some(vec![]);
        let e = i.run(&parse(late).unwrap()).unwrap_err();
        let o = i.capture.unwrap();
        assert!(o.len() == 2 && o[0] == "[1, 2, 3] 50005000" && o[1].starts_with("клітинка s.b[0]: немає елемента 0"), "{o:?}");
        assert!(e.starts_with("Рядок 8: "), "{e}");
    }
    // Простір: однаково поточково, пакетом і на багатьох ядрах; залежності не губляться
    let sp = "let d = 3\nspace s[x] {\na = try { 12 / (x - d) } else { -1 }\nb = try { b2 } else { 7 }\nb2 = b + 1\nc = try { a[x: x - 1] + [1, 2][x % 3] } else e { len(e) }\n}\n";
    assert_eq!(out(&format!("{sp}print(s.a[0..5])\nd = 0\nprint(s.a[0..2], s.b[1])")), "[-4, -6, -12, -1, 12, 6]|[-1, 12, 6] 7");
    let many = big(&format!("{sp}print(s.c[0..5999])\nprint(sum(s.a[0..5999]))")).unwrap();
    let one = big(&format!("{sp}let l = []\nlet t = 0\nfor x in range(0, 6000) {{\nl = push(l, s.c[x])\nt = t + s.a[x]\n}}\nprint(l)\nprint(t)")).unwrap();
    assert_eq!(many[0], one[0]);
    assert!((many[1].parse::<f64>().unwrap() - one[1].parse::<f64>().unwrap()).abs() < 1e-9);
    // Паралельна стрілка: заборонена дія всередині try не має перетворитися на запасний варіант
    let s = "let n = 0\nfn bump(x) {\nlet a = 0\nfor i in range(0, 300) { a = (a * 31 + i * x) % 1009 }\nn = n + 1\nreturn a\n}\nlet l = range(0, 3000) |> map(x => try { bump(x) } else { -1 })\nprint(n, l |> filter(v => v == -1) |> len())";
    assert_eq!(big(s).unwrap(), ["3000 0"]);
    for s in ["try { 1 }", "let x = try { 1 }", "try { 1 / 0 } else { 1 / 0 }", "let x = try { fail(\"a\") } else { fail(\"b\") }", "fail()", "let try = 1", "try { let q = 1 } else { }\nprint(q)"] {
        assert!(run(s).unwrap_err().starts_with("Рядок "), "{s}");
    }
}
#[test]
fn sort_by_arrow() {
    assert_eq!(out("let l = [{n: \"б\", v: 2}, {n: \"а\", v: 2}, {n: \"в\", v: 1}]\nprint(l |> sort(x => x.v) |> map(x => x.n) |> join(\"\"), l |> sort(x => x.n) |> map(x => x.v), [1, 3, 2] |> sort(x => -x))"), "вба [2, 2, 1] [3, 2, 1]");
    assert!(run("[1, 2] |> sort(x => [x])").is_err());
    assert_eq!(out("print(sort([9007199254740993, 9007199254740992.0, 1, -0.5]))"), "[-0.5, 1, 9007199254740993, 9007199254740992]");
}
/// Запускає справжню команду `tria`.
fn cli(name: &str, src: &str, args: &[&str]) -> (i32, String) {
    let f = std::env::temp_dir().join(format!("tria_cli_{}_{}.tria", std::process::id(), name));
    std::fs::write(&f, src).unwrap();
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_tria")).arg("run").args(args).arg(&f).output().unwrap();
    let _ = std::fs::remove_file(&f);
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).into_owned())
}
#[test]
fn safe_mode_contains_hostile_programs() {
    let (c, o) = cli("ok", "print(1 + 1)", &["--safe"]);
    assert_eq!((c, o.trim()), (0, "2"));
    let (c, o) = cli("loop", "print(\"до\")\nlet i = 0\nwhile true { i = i + 1 }", &["--time", "1"]);
    assert!(c == 3 && o.contains("до") && o.contains("ліміт часу"), "{c} {o}");
    for (n, s) in [("str", "let s = \"aaaaaaaa\"\nfor i in range(0, 60) { s = s + s }"), ("list", "let l = [1, 2]\nfor i in range(0, 60) { l = l + l }"),
        ("range", "let l = []\nfor i in range(0, 100) { l = [l, range(0, 9000000)] }"), ("push", "fn f() {\nlet l = []\nwhile true { l = push(l, \"x\") }\n}\nf()")] {
        let (c, o) = cli(n, s, &["--mem", "64"]);
        assert!(c == 3 && o.contains("ліміт пам'яті"), "{n}: {c} {o}");
    }
    let target = std::env::temp_dir().join(format!("tria_escape_{}", std::process::id()));
    let path = target.to_str().unwrap().replace('\\', "/");
    for s in [format!("channel c = light(\"{path}\", \"x\")"), format!("channel c = sound(\"{path}\", \"x\")"), "channel c = udp(\"127.0.0.1:0\")".into()] {
        let (c, o) = cli("net", &s, &["--safe"]);
        assert!(c == 1 && o.contains("синхронізація вимкнена"), "{c} {o}");
    }
    assert!(!target.exists());
    assert_eq!(cli("bad", "print(1)", &["--mem", "0"]).0, 1);
    assert_eq!(cli("bad2", "print(1)", &["--saef"]).0, 1);
}
#[test]
fn language_works_without_sync_plugin() {
    let go = |s: &str| {
        let mut i = Interp::new();
        i.capture = Some(vec![]);
        i.run(&parse(s).unwrap()).map(|_| i.capture.unwrap())
    };
    assert_eq!(go("print(1)").unwrap(), ["1"]);
    assert!(go("channel c = udp(\"127.0.0.1:0\")").unwrap_err().contains("плагіна sync"));
}
