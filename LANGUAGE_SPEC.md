# TRIA Language Specification (v0.13)

> **Audience:** Human developers and AI coding agents.
> Read this specification to write valid, idiomatic, bug-free `.tria` programs on the first try.

---

## 1. Overview

**TRIA** is a standalone, dynamically typed, multi-dimensional programming language with a zero-dependency Rust runtime (`tria`).

Its six core pillars are:
1. **Standard Expressive Core:** Variables (`let`), functions (`fn`), loops (`for`, `while`), conditionals (`if`/`else if`/`else`), lists, Unicode identifiers (`температура`, `місто`), REPL, and `.tria` scripts.
2. **Multi-Dimensional Variables (`@dim`):** Every top-level variable carries built-in temporal/history dimensions (`@time`, `@ver`, `@prev`, `@history`, `@dims`) plus arbitrary user-defined dimensions (`x@trust = 95`, `x@geo = "Київ"`).
3. **First-Class Quantization (`TQ8` / `TQ4`):** Numeric vectors can be compressed into 8-bit (`quant8`) or 4-bit (`quant4`) blocks and operated on directly (`q[i]`, `len(q)`, `qdot`, `qsum`, `qmean`, `qmin`, `qmax`, `q1 + q2`, `q * k`) without unpacking to a list.
4. **Probabilistic Superposition (`?{...}`):** Uncertain values hold weighted states simultaneously; arithmetic and comparison operators lift automatically across all states (`d + d`), with `expect()`, `entropy()`, `chance()`, `likely()`, and `collapse()`.
5. **Spaces (`space`):** One rule describes every point of an N-dimensional space; a region of points is computed in one pass (section 12).
6. **Quantum Registers (`qubits`):** Exact state-vector simulation with complex amplitudes, where ordinary TRIA expressions act as oracles (section 16).

TRIA also includes reactive dataflow (`flow`, `on`) and optional multi-channel state synchronization (`channel`, `sync`, `listen`).

---

## 2. CLI Usage

```bash
tria run <file.tria> [args]   # Execute a TRIA source file; args() returns the rest
tria repl                # Start interactive REPL
```

Limits (for `run` and `repl`), useful for code you did not write:

Flags go before the file name; everything after it belongs to the program.

| Flag | Effect |
|---|---|
| `--safe` | No network, no file functions (section 19), imports only from the program's own folder; 1024 MB and 60 s unless set explicitly |
| `--mem MB` | Heap limit in megabytes |
| `--time S` | Wall-clock limit in seconds |

A program that exceeds a limit is stopped with exit code `3`. Ordinary errors give exit code `1`.

---

## 3. Lexical Rules & Grammar (EBNF)

### 3.1 Lexical Rules
- **Comments:** `#` or `//` to end of line.
- **Line-Oriented Statements:** **Exactly ONE statement per line.** Semicolons are NOT used. Writing `let a = 1 let b = 2` on one line is a syntax error.
- **Identifiers:** Start with an alphabetic Unicode character or `_`, followed by alphanumeric Unicode characters or `_`. Cyrillic and other Unicode scripts are fully supported.
- **Reserved Keywords:**
  `let`, `flow`, `sync`, `via`, `channel`, `device`, `fn`, `on`, `if`, `else`, `while`, `for`, `in`, `return`, `break`, `true`, `false`, `nil`, `and`, `or`, `not`, `space`, `burst`, `import`, `try`
- **Literals:**
  - `int`: 64-bit signed integer (`0`, `42`, `-7`, `0xff`). Overflow raises a runtime error.
  - `float`: 64-bit IEEE-754 float (`3.14`, `0.5`).
  - `bool`: `true`, `false`.
  - `nil`: `nil`.
  - `text`: double-quoted UTF-8 string (`"hello\n"`, escapes: `\n`, `\r`, `\t`, `\"`, `\\`).

### 3.2 Formal Grammar (EBNF)

```ebnf
program     = { stmt } EOF ;
block       = "{" { stmt } "}" ;

stmt        = "let" IDENT "=" expr
            | "flow" IDENT "=" expr
            | "sync" IDENT "=" expr "via" IDENT { "," IDENT }
            | "channel" IDENT "=" IDENT "(" [ expr_list ] ")"
            | "device" expr
            | "fn" IDENT "(" [ param_list ] ")" block
            | "on" IDENT block
            | "if" expr block [ "else" ( "if" expr block ... | block ) ]
            | "try" block "else" [ IDENT ] block
            | "while" expr block
            | "for" IDENT "in" expr block
            | "return" [ expr ]
            | "break"
            | "import" TEXT "as" IDENT
            | IDENT "=" expr
            | IDENT path "=" expr
            | IDENT "@" IDENT "=" expr
            | "space" IDENT "[" axis { "," axis } "]" "{" { IDENT "=" expr } "}"
            | IDENT "." IDENT indexes "=" expr
            | expr ;

path        = ( "[" expr "]" | "." IDENT ) { "[" expr "]" | "." IDENT } ;
axis        = IDENT [ "*" INT ] ;
indexes     = "[" index { "," index } "]" ;
index       = [ IDENT ":" ] expr [ ".." expr ] ;

expr_list   = expr { "," expr } ;
param_list  = IDENT { "," IDENT } ;

expr        = or_expr { "|>" IDENT [ "(" [ call_args ] ")" ] } ;
call_args   = expr_list | [ expr_list "," ] arrow ;
arrow       = IDENT "=>" expr ;              (* only for map, filter, sort, mark, permute *)
or_expr     = and_expr { "or" and_expr } ;
and_expr    = eq_expr  { "and" eq_expr } ;
eq_expr     = cmp_expr { ( "==" | "!=" ) cmp_expr } ;
cmp_expr    = add_expr { ( "<" | ">" | "<=" | ">=" ) add_expr } ;
add_expr    = mul_expr { ( "+" | "-" ) mul_expr } ;
mul_expr    = unary    { ( "*" | "/" | "%" ) unary } ;
unary       = ( "-" | "not" ) unary | postfix ;
postfix     = primary { "(" [ call_args ] ")" | "[" expr "]" | "." IDENT } ;

primary     = INT | FLOAT | TEXT | "true" | "false" | "nil"
            | IDENT [ "@" IDENT ]
            | IDENT "." IDENT indexes
            | IDENT indexes
            | ( "near" | "around" ) "(" IDENT [ indexes ] { "," IDENT } ")"
            | "burst" "{" expr ":" expr { "," expr ":" expr } "}"
            | "if" expr "{" expr "}" "else" ( "{" expr "}" | "if" ... )
            | "try" "{" expr "}" "else" [ IDENT ] "{" expr "}"
            | "(" expr ")"
            | "[" [ expr_list ] "]"
            | "{" [ key ":" expr { "," key ":" expr } ] "}"   (* key = IDENT or expr *)
            | IDENT "." IDENT "(" [ call_args ] ")"            (* module function *)
            | "?{" expr ":" expr { "," expr ":" expr } "}" ;
```

### 3.3 Operator Precedence (Lowest to Highest)
0. `|>` (pipe; the only operator that may start a new line)
1. `or` (short-circuiting on `bool`)
2. `and` (short-circuiting on `bool`)
3. `==`, `!=`
4. `<`, `>`, `<=`, `>=`
5. `+`, `-`
6. `*`, `/`, `%`
7. Unary `-`, `not`
8. Function call `f(...)`, Indexing `a[i]`
9. Dimension access `x@dim`

---

## 4. Type System

| Type (`type(v)`) | Description | Examples |
|---|---|---|
| `int` | 64-bit signed integer (checked arithmetic; overflow = error) | `0`, `-42`, `1000` |
| `float` | 64-bit floating-point | `3.14`, `7 / 2` (`3.5`) |
| `bool` | Boolean | `true`, `false` |
| `text` | UTF-8 string | `"Київ"`, `"a" + 1` (`"a1"`) |
| `nil` | Absence of value | `nil` |
| `list` | Dynamic heterogeneous list | `[1, "a", true]` |
| `map` | Text keys to any values, always in alphabetical key order | `{name: "Олег", tags: [1, 2]}` |
| `bytes` | Bytes, `b[i]` is an `int` from 0 to 255 (section 22) | `bytes("Київ")`, `bytes([1, 0xff])` |
| `maybe` | Weighted probability distribution (max 4096 states, normalized to sum 1.0) | `?{ "sun": 70, "rain": 30 }` |
| `quant` | Compact 8-bit (`TQ8`) or 4-bit (`TQ4`) affine-quantized numeric vector (max 65,536 elements) | `quant8([1, 2, 3])` |
| `qubits` | Quantum register of 1 to 20 qubits (complex amplitudes) | `qubits(2)` |

**Division note:** `/` always returns `float` (`7 / 2 == 3.5`). Division or modulo by `0` raises a runtime error.
**Equality:** numbers compare by value at any depth: `1 == 1.0` and `[1] == [1.0]` are `true`.
**String concatenation:** `+` with either operand as `text` converts the other operand to string and concatenates (`"v=" + 1` -> `"v=1"`).

---

## 5. Multi-Dimensional Variables (`@dim`)

Every top-level variable declared with `let`, `flow`, or `sync` has orthogonal dimensions accessed via `name@dim`.

### 5.1 Built-in Read-Only Dimensions
| Dimension | Type | Meaning |
|---|---|---|
| `x@time` | `int` | Unix timestamp in **milliseconds** of the last write to `x`. *(On `sync` variables: logical hybrid clock `u32`)* |
| `x@ver` | `int` | Monotonic write version counter (starts at `1` on declaration, increments on every assignment). |
| `x@prev` | `any` | Value of `x` immediately before the last write (`nil` if never mutated). |
| `x@history` | `list` | Bounded chronological list of up to the last **64** values of `x` (oldest first, current last). |
| `x@dims` | `list[text]` | Sorted list of all available dimension names on `x` (built-in + custom). |
| `x@from` | `text` | *(Only on `sync` variables)* 16-bit hex sender device ID, e.g. `"#a1b2"`. |
| `x@via` | `text` | *(Only on `sync` variables)* Channel name through which the latest value arrived (`"local"`, `"net"`, etc.). |

### 5.2 Custom Writable Dimensions
Any custom dimension can be attached to a top-level variable (`let`, `flow`, `sync`) using `x@dim = expr`:

```tria
let temp = 18.5
temp@unit = "°C"
temp@geo = "Київ"
temp@trust = 98

temp = 20.0
print(temp, temp@prev, temp@ver, temp@unit, temp@trust)
# Output: 20 18.5 2 °C 98
```

- Assigning to a built-in read-only dimension (`time`, `ver`, `prev`, `history`, `dims`, `from`, `via`) raises a runtime error.
- Reading an unset custom dimension raises a runtime error.

---

## 6. First-Class Quantization (`TQ8` / `TQ4`)

Quantized vectors store `f32` arrays using affine min/max quantization:
- **`quant8(list)` (`TQ8`):** 16-byte header + `N` bytes (4× smaller than `f32`, ~0.2% max error).
- **`quant4(list)` (`TQ4`):** 16-byte header + `ceil(N / 2)` bytes (8× smaller than `f32`, ~3.3% max error).
- Maximum vector length: `65,536` elements. `NaN` and `±Inf` are rejected.

### 6.1 Operations Directly on `quant` Values
All math operations below execute directly on the compressed `TQ8`/`TQ4` buffer in Rust without decoding to a `list`:

| Operation | Signature | Complexity | Description |
|---|---|---|---|
| `quant8(list)` | `list[num] -> quant` | `O(N)` | Encode numeric list to 8-bit `TQ8` |
| `quant4(list)` | `list[num] -> quant` | `O(N)` | Encode numeric list to 4-bit `TQ4` |
| `dequant(q)` | `quant -> list[float]` | `O(N)` | Decode back to float list |
| `len(q)` | `quant -> int` | `O(1)` | Number of elements |
| `size(q)` | `quant -> int` | `O(1)` | Wire/serialized byte size |
| `q[i]` | `quant[int] -> float` | `O(1)` | Direct indexed read |
| `qmin(q)` / `qmax(q)` | `quant -> float` | `O(1)` | Minimum / maximum value |
| `qsum(q)` / `qmean(q)` | `quant -> float` | `O(N)` | Sum / arithmetic mean (integer inner loop) |
| `qdot(a, b)` | `(quant, quant) -> float` | `O(N)` | Exact integer-reduced dot product on compressed blocks |
| `a + b` | `quant + quant -> quant` | `O(N)` | Elementwise addition (returns Q8 if either is Q8, else Q4) |
| `q * k` / `k * q` | `quant * num -> quant` | `O(1)` (`k >= 0`) / `O(N)` (`k < 0`) | Exact affine scalar multiplication |
| `linspace(a, b, n)` | `(num, num, int) -> list[float]` | `O(N)` | `n` evenly spaced floats from `a` to `b` |
| `zeros(n)` | `int -> list[float]` | `O(N)` | `n` zeros (`0.0`) |

---

## 7. Probabilistic Superposition (`maybe`)

A `maybe` literal `?{ v1: w1, v2: w2, ... }` creates a normalized probability distribution (weights must be `>= 0`, total weight `> 0`, max `4096` distinct states).

### 7.1 Automatic Lifting
Unary (`-`, `not`) and binary (`+`, `-`, `*`, `/`, `%`, `==`, `!=`, `<`, `>`, `<=`, `>=`, `and`, `or`) operators automatically apply across all state combinations and merge equal outcomes by summing their probabilities:

```tria
let d = ?{ 1: 1, 2: 1 }
let sum = d + d          # ?{ 2: 25%, 3: 50%, 4: 25% }
print(chance(sum == 3))  # 0.5
```

### 7.2 Observation & Information Theory Functions
- `collapse(m)`: Samples one concrete value according to the distribution (uses deterministic PRNG seedable via `seed(n)`). On non-`maybe`, returns `m`.
- `likely(m)`: Returns the highest-probability value. On non-`maybe`, returns `m`.
- `chance(m)` / `chance(m, target)`: Returns probability (`float` in `0.0..=1.0`) of `true` (1-arg form) or `target` (2-arg form).
- `expect(m)`: Expected value $\mathbb{E}[m] = \sum v_i p_i$ (requires numeric states).
- `entropy(m)`: Shannon entropy $H(m) = -\sum p_i \log_2(p_i)$ in bits (`0.0` for deterministic values).

**Control-flow safety:** Using an unresolved `maybe` as the condition of an `if` or `while` **statement** is a runtime error (an `if` **expression** explodes instead, see section 13). Explicitly use `collapse(...)`, `likely(...)`, or `chance(...) > threshold`.

---

## 8. Reactive Dataflow (`flow` and `on`)

- **`flow name = expr`** (top-level only): Declares a lazy reactive binding. Every time `name` is read, `expr` is evaluated against current state. Cyclic `flow` dependencies are detected and raise a runtime error. Functions and flows are hoisted across the file.
- **`on name { ... }`** (top-level only): Registers an observer that runs whenever top-level variable or flow `name` changes value. Infinite mutual `on` loops are aborted after 1000 rounds with an error.

```tria
let a = 1
flow b = a * 2
on b { print("b changed to", b) }
a = 4   # prints: b changed to 8
a = 4   # no change -> silent
a = 5   # prints: b changed to 10
```

---

## 9. Built-in Functions Reference

| Function | Arguments | Return | Notes |
|---|---|---|---|
| `print(...)` | any count | `nil` | Prints space-separated values + newline |
| `len(x)` | `list \| map \| text \| bytes \| quant` | `int` | Character count for `text`, element count for `list`/`quant` |
| `size(v)` | any | `int` | Wire-encoded byte size of value |
| `push(list, v)` | `(list, any)` | `list` | Returns a new list with `v` appended (immutable) |
| `range(a, b)` | `(int, int)` | `list[int]` | Half-open `[a, b)`, max 10M. Zero-alloc fast path in `for i in range(a, b)` |
| `zeros(n)` | `int` | `list[float]` | `n` floats `0.0` (max 65,536) |
| `linspace(a, b, n)` | `(num, num, int)` | `list[float]` | `n` evenly spaced floats in `[a, b]` (max 65,536) |
| `text(v)` | any | `text` | String representation |
| `type(v)` | any | `text` | Type name (`"int"`, `"float"`, `"bool"`, `"text"`, `"nil"`, `"list"`, `"map"`, `"maybe"`, `"quant"`, `"qubits"`) |
| `now()` | none | `int` | Current Unix timestamp in seconds |
| `now_ms()` | none | `int` | Current Unix timestamp in milliseconds |
| `seed(n)` | `int` | `nil` | Seed the PRNG used by `collapse()` |
| `quant8(l)` / `quant4(l)` | `list[num]` | `quant` | 8-bit / 4-bit quantization |
| `dequant(q)` | `quant` | `list[float]` | Decode quantized vector |
| `qdot(a, b)` | `(quant, quant)` | `float` | Fast integer-reduced dot product |
| `qsum(q)` / `qmean(q)` | `quant` | `float` | Sum / mean directly on compressed buffer |
| `qmin(q)` / `qmax(q)` | `quant` | `float` | Min / max in `O(1)` |
| `collapse(m)` | `maybe \| any` | `any` | Sample one state |
| `likely(m)` | `maybe \| any` | `any` | Most probable state |
| `chance(m [, x])` | `(any [, any])` | `float` | Probability of `true` or `x` |
| `expect(m)` | `maybe[num] \| num` | `float` | Expected value |
| `entropy(m)` | `maybe \| any` | `float` | Shannon entropy in bits |
| `listen(sec)` | `num` | `nil` | Poll sync channels for `sec` seconds |
| `sum avg min max` | `list` | `num \| nil` | Skip `nil`; empty list gives `0` for `sum`, `nil` otherwise |
| `count any all` | `list` | `int` / `bool` | `count`: items that are neither `nil` nor `false` |
| `count(list, v)` | `(list, any)` | `int` | Items equal to `v` |
| `join(list, sep)` | `(list, text)` | `text` | Concatenate items |
| `point(n, v)` | `(int, any)` | `list` | `n` copies of `v`, useful as a coordinate list |
| `computed()` | none | `int` | How many space cells have been computed so far |
| `map(v, x => e)` / `filter(v, x => cond)` | `list \| maybe` | same kind | See section 15 |
| `pi() sqrt(x) sin(x) cos(x)` | `num` | `float` | Radians; `sqrt` of a negative number is an error |
| `abs(x)` | `num` | `num` | Keeps `int` as `int` |
| `floor(x)` / `round(x)` | `num` | `int` | |
| `div(a, b)` | `(int, int)` | `int` | Integer division truncated toward zero, pairs with `%` |
| `bit(a, k)` | `(int, int)` | `int` | Bit `k` (0 to 63) of `a` |

---

## 10. Optional Multi-Channel Sync

TRIA also supports optional CRDT-synced variables across heterogeneous channels (`udp`, `sound`, `light`) when `TRIA_KEY` is set in the environment:

```tria
channel net = udp("127.0.0.1:9101", "127.0.0.1:9102")
sync alert = "" via net
alert = "Ready"
listen(1)
```

---

## 11. Strict Rules & Common Pitfalls for AI Agents

1. **One statement per line.** Never put two statements on the same line (`let a = 1 let b = 2` is invalid).
2. **No semicolons.** Do not terminate statements with `;`.
3. **Declare what you assign.** `x = 1` fails unless `let x = ...` (anywhere at top level) or an earlier `sync x = ...` exists.
4. **Top-level declarations only.** `fn`, `flow`, `on`, `sync`, `channel` are only allowed at the top level (never nested inside functions or blocks).
5. **Immutable `push`.** `push(xs, v)` returns a new list; write `xs = push(xs, v)`. Inside a function this grows a local list in place. A top-level variable keeps its history, so there each `push` copies the list: build long lists in a function or with `map`.
   Lists may be nested at most 1000 levels deep.
6. **Strict booleans in conditions.** `if 1 {}` and `if ?{true: 1, false: 1} {}` are errors; conditions must evaluate to `bool`.
7. **Read-only built-in dimensions.** Never assign to `x@time`, `x@ver`, `x@prev`, `x@history`, `x@dims`, `x@from`, or `x@via`.
8. **Use `for i in range(a, b)` for tight loops.** It runs on a zero-allocation fast path in the runtime.
9. **Max recursion depth:** 2000 frames.

---

## 12. Spaces (`space`)

```tria
space house[x, y, floor] {
  action = if danger > 60 { "leave" } else { "calm" }
  danger = max(near(smoke)) / 2 + smoke
  smoke = 0
}
house.smoke[5, 5, 2] = 80
print(house.action[0..9, 0..9, 0..9])   # 1000 decisions
```

- A cell rule applies to **every** point. Rule order does not matter. Cyclic cells are an error.
- Axes hold `int` or `text`. `space s[d * 100]` declares axes `d1` ... `d100`.
- Inside a rule: an axis name is the current coordinate; a cell name is that cell at the same point; `here` is the coordinate list.
- `cell[t: t - 1]` shifts one axis. `cell[t: 0..t]` returns a list. Ranges `a..b` are **inclusive** (unlike `range`).
- `near(cell [, axes])`: neighbours at +-1 along each integer axis. `around(cell [, axes])`: also diagonals, max 10 axes.
- Outside: `s.cell[1, 2]` or `s.cell[d7: 1]` (unnamed axes are `0`). A list index supplies several coordinates.
- `s.cell[...] = v` overrides the rule at those points; only dependent cells are recomputed.
- Evaluation is lazy: only requested points are computed. Max 10M points per request; dependency chains up to 10,000.
- Rules are pure: no `print`, `collapse`, `now`, `listen`, or assignments to globals, cells or dimensions.
- `if` inside a rule is an expression and needs `else`.
- Folds over a region (`sum avg min max count any all`) accept up to 100M points and never build a list.
- Regions of 4096+ points use the vector engine. It falls back to the ordinary path for `here`, multi-statement functions, `maybe` and ranges inside rules. Results are identical.

---

## 13. Explosive Evaluation

**Order-free program.** Top-level `let`, `flow`, `fn` and `space` are visible everywhere. A `let` read before its line is computed on demand, once. Statements with effects (`print`, assignment, `listen`) still run in written order.

**`burst`** evaluates every branch whose condition is `true` and returns a list of their values:

```tria
print(burst { 5 > 1: "a", 5 > 9: "b", true: "c" })   # [a, c]
```

**`if` over `maybe`** (expression form only) enters all branches and returns a `maybe`. Inside a branch, variables named in the condition hold exactly the state that led there:

```tria
let x = ?{1: 1, 10: 3}
print(if x > 5 { x * 2 } else { x - 1 })   # ?{0: 25.0%, 20: 75.0%}
```

---

## 14. Sync Plugin

Sections 5 (`@from`, `@via`) and 10 are provided by the optional crate `tria-sync`. In a build with `--no-default-features`, `channel`, `sync` and `device` raise an error.

---

## 15. Pipes and Arrows

`a |> f(b)` is exactly `f(a, b)`; `a |> f` is `f(a)`. A chain may continue on the next line:

```tria
let total = [3, 1, 2]
  |> map(x => x * 10)
  |> filter(x => x > 10)
  |> sum()                 # 50
```

- An arrow `x => expr` is allowed only as the last argument of `map`, `filter`, `sort`, `mark`, `permute`. It is not a value: it cannot be stored or passed to your own function.
- The arrow variable hides any variable, axis or cell with the same name inside the body only.
- **On `maybe`:** `map` transforms every state as a whole; `filter` conditions the distribution on the predicate and renormalizes (an error if nothing is left).

**Automatic parallelism.** When `map`, `filter`, `mark` or `permute` runs longer than about 3 ms, the remaining items are spread over all CPU cores. Results always keep the input order. If the arrow changes a global variable, prints, uses randomness or time, reads a space, or fails, the parallel attempt is discarded and the work continues in written order, so the result is the same either way. For speed, keep arrows free of side effects.

**Pitfall:** operators treat operands as independent, so `m + m` is two separate throws. Use `m |> map(x => x + x)` for the same throw twice.

---

## 16. Quantum Registers

`qubits(n)` creates `n` qubits (1 to 20) in state 0; `qubits(n, k)` starts in basis state `k`. **Qubit 0 is the lowest bit** of the state number. Printed kets show the highest qubit on the left.

This is an exact simulation on an ordinary processor: memory and time grow as `2^n`, so there is no quantum speedup. Registers are ordinary immutable values: a gate returns a new register, and copying is allowed although real hardware forbids it.

```tria
let bell = qubits(2) |> h(0) |> cnot(0, 1)
print(bell)                                  # 0.707|00⟩ + 0.707|11⟩
print(outcomes(bell))                        # ?{0: 50.0%, 3: 50.0%}
```

| Function | Meaning |
|---|---|
| `h x y z s t (r, q)` | One-qubit gates |
| `rx ry rz phase (r, q, angle)` | Rotations, radians |
| `cnot cz swap (r, a, b)`, `cphase(r, a, b, angle)`, `toffoli(r, a, b, target)` | Multi-qubit gates; in `cnot` the control comes first |
| `qft(r)`, `iqft(r)`, `qft(r, first, count)` | Quantum Fourier transform and its inverse, whole register or part of it |
| `mark(r, k => cond)` | Oracle: flips the sign of every basis state `k` where `cond` is `true` |
| `permute(r, k => expr)` | Moves state `k` to `expr`; an error if the function is not reversible |
| `outcomes(r)`, `outcomes(r, [q0, q1])` | Measurement distribution as `maybe`; `q0` becomes the lowest bit. Max 4096 results |
| `measure(r)` | One random result for the whole register; `r` itself does not change |
| `observe(r, q)` | `[bit, register after measuring q]` |
| `entanglement(r, q)` | Entropy of qubit `q` in bits: 0 independent, 1 fully entangled |
| `amps(r)` | List of `[re, im]` |
| `len(r)` | Number of qubits |

- `measure` and `observe` use the PRNG seeded by `seed(n)` and are not allowed inside space rules.
- Separate `outcomes` calls are independent distributions. To compare entangled qubits, take the joint result: `outcomes(r) |> map(m => bit(m, 0) == bit(m, 1))`.
- `x@history` of a variable holding more than 12 qubits keeps only the current register.
- Your own functions take priority over gates with the same name.

---

## 17. Maps, Text and JSON

```tria
let user = {name: "Олег", tags: [1, 2]}
user.tags[0] = 10            # change one element in place
user["age"] = 30             # add a key
print(user.name, user.tags, get(user, "email", "-"))
for key in user { print(key, user[key]) }
```

- `{name: 1}` uses the text `"name"` as the key. For a computed key write `{(k): 1}`.
- `m.name` and `m["name"]` are the same. Reading a missing key is an error; use `get(m, key, default)` or `has(m, key)`.
- Maps and lists are values: `let b = a` followed by a change to `a` does not affect `b`.
- Assigning to an element of a list beyond its end is an error; use `push`.

| Function | Meaning |
|---|---|
| `keys(m)`, `values(m)`, `has(m, k)`, `remove(m, k)` | `remove` returns a new map |
| `get(m, k, default)`, `get(list, i, default)` | Read without an error |
| `m1 + m2` | Merge; values of `m2` win |
| `to_json(v)`, `from_json(text)` | `maybe`, `quant`, `qubits`, NaN have no JSON form |
| `split(s)` | Words: splits at any run of whitespace |
| `split(s, sep)`, `join(list, sep)`, `trim(s)`, `upper(s)`, `lower(s)`, `replace(s, a, b)` | |
| `contains(text, part)`, `contains(list, v)` | `bool` |
| `slice(x, from, to)` | Part of a `text`, `list` or `bytes`, `to` excluded |
| `sort(list)`, `sort(list, x => key)` | Ascending, stable; the values or keys are all numbers or all text |
| `num(text)` | `int`, `float` or `nil` if it is not a number |

## 18. Modules

```tria
import "lib/geo.tria" as geo
print(geo.area(3, 4), geo.scale)
```

- The path is relative to the importing file. Names of different files never collide.
- `geo.name` reads variables, flows, spaces (`geo.grid.v[1, 2]`) and calls functions. Only the module itself can change its variables.
- A module imported from several files exists once and its statements run once, before the importing program. Circular imports are an error.
- `on` and `x@dim` work only with names of the same file.

## 19. Files and Input

| Function | Meaning |
|---|---|
| `read_file(path)`, `write_file(path, text)`, `file_exists(path)` | UTF-8 text; the path is relative to the current folder; `write_file` replaces the file |
| `args()` | Command-line arguments after the file name, `list[text]` |
| `read_line()` | One line from standard input, `nil` at the end |

| `read_bytes(path)`, `write_bytes(path, bytes)` | The same for `bytes` |
| `list_files(folder)` | Paths of all files inside, including subfolders |
| `fetch(url)` | HTTP GET, returns a map (below) |
| `fetch_all(urls, n)` | Up to `n` (1 to 64) requests at a time; results keep the order of `urls` |
| `random_bytes(n)` | Random bytes of the operating system, suitable for keys |
| `sleep(seconds)` | Pause |

They are not allowed inside space rules, and `--safe` disables files and `fetch`.

`fetch` returns `{url, status, headers, body, ms, error}`: `body` is `bytes`, header names are lowercase, `error` is `""` on success. It does not raise an error when the server fails: then `status` is `0` and `error` holds the reason. Redirects are not followed (`status` 301, `headers.location`). Limits: 20 MB and 15 s per answer. `https://` uses the `curl` program of the system.

## 20. Errors: `try` and `fail`

```tria
let price = try { num(read_file("price.txt")) * 2 } else { 0 }

try {
  if price < 10 { fail("too cheap: " + price) }
  print("ok")
} else reason {
  print("skipped:", reason)      # skipped: too cheap: 0
}
```

- `else` is required. The optional name after it holds the reason as `text`, without line numbers.
- `fail(message)` raises an error that `try` can catch. Uncaught, it stops the program like any other error.
- Changes made before the error stay. `return` and `break` inside `try` work as usual.
- The expression form works anywhere, including space rules and arrows.
- `--mem` and `--time` limits cannot be caught.
- A rule fails only if it actually reads a `let` that could not be computed.

## 21. Performance Notes

- Loops over numbers, `bytes` and lists of numbers inside such a function are translated further, into typed code without allocation: 1,000,000 steps of `while` take about 16 ms. A call to your own function inside the loop, a map or text keeps the loop on the ordinary compiled path.
- `b = b + part`, `l = push(l, v)` and `l = f(l, x)` inside a function change the buffer in place.
- Functions that change only their own variables (numbers, text, lists, maps, calls to similar functions) are translated once and run several times faster. Put hot loops in such a function instead of the top level: a function that assigns to a global variable, prints or reads a space runs on the ordinary path.
- `map` and `filter` over lists are translated together with the function around them. A function that uses `try` or `sort` with an arrow runs on the ordinary path.
- `sum avg min max count any all` over a region keep only running totals, so 100M points need a few tens of megabytes.
- Changing a global variable recomputes only the cells of rules that read it, directly or through other rules.

## 22. Bytes, Bits and Cryptography

```tria
let b = bytes("Hi") + bytes([33, 0xff])
print(len(b), b[0], hex(b))          # 4 72 486921ff
b[0] = 104                           # change one byte
print(find(b, "i"), utf8(slice(b, 0, 3)))   # 1 hi!
```

| Function | Meaning |
|---|---|
| `bytes(text)`, `bytes(list)`, `bytes(n)` | UTF-8 of a text, numbers 0 to 255, `n` zeros |
| `utf8(b)`, `utf8_lossy(b)` | Text; `utf8` gives `nil` if the bytes are not valid UTF-8 |
| `hex(b)`, `unhex(text)` | |
| `b1 + b2`, `push(b, n)`, `slice(b, from, to)`, `contains(b, part)` | As for lists; `lower` and `upper` change ASCII letters only |
| `find(x, part [, from])` | Position in `bytes` or `text`, `-1` if absent |
| `int_bytes(v, n)`, `read_int(b, at, n)`, `f64_bytes(v)`, `read_f64(b, at)` | Little-endian numbers |
| `band bor bxor (a, b)`, `shl shr (a, k)`, `rotl32(a, k)` | Bit operations on `int`; `shr` fills with zeros |
| `sha256(b)`, `hmac256(key, b)` | 32 bytes |
| `x25519_public(secret)`, `x25519(secret, public)` | Key agreement, RFC 7748 |
| `seal(key, nonce, aad, data)`, `open(key, nonce, aad, data)` | ChaCha20-Poly1305, RFC 8439: 32-byte key, 12-byte nonce. `open` gives `nil` if the data was changed |

- **Never use one nonce twice with the same key.**
- The cryptography is checked against known answers and against Node.js, but has had no independent security audit. Treat it as experimental and do not protect critical secrets with it.
- The built-in functions avoid branches and table lookups that depend on secrets, but this has not been confirmed by timing measurements. TRIA code around them gives no such protection: in particular, do not compare secret tags with `==`; let `open` check them.

## 23. Libraries (`libs/`)

| File | What it does |
|---|---|
| `crawl.tria` | Site crawler: `site(url, {max, at_once, pace, depth, sitemap})`, `problems(pages)`, `parse(body, url)`. Follows robots.txt, 5 requests per second by default. Does not run JavaScript |
| `noise.tria` | Noise XX handshake with optional PSK, byte-compatible with `hromada` |
| `merkle.tria`, `versions.tria` | RFC 9162 tree with proofs, LEB128, version vectors, as in `@hromada/sync` |
| `recpack.tria` | RPT1 tables readable by `@hromada/recpack` (stored without zstd compression), FastCDC |
