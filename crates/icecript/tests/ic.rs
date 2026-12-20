use icecript::{Host, HostError, HostSpec, NativeSpec, Outcome, RunOptions, Value, compile, render, run};

const NATIVES: &[NativeSpec] = &[
    NativeSpec { name: "rect", min: 5, max: 5, usage: "rect(x, y, w, h, color)" },
    NativeSpec { name: "stop", min: 0, max: 0, usage: "stop()" },
];
const SPEC: HostSpec = HostSpec { natives: NATIVES, constants: &[("RED", 4.0)] };

#[derive(Default)]
struct TestHost {
    out: Vec<String>,
    rects: Vec<Vec<f64>>,
}

impl Host for TestHost {
    fn print(&mut self, text: &str) {
        self.out.push(text.to_string());
    }

    fn call(&mut self, index: usize, args: &[Value]) -> Result<Value, HostError> {
        match index {
            0 => {
                self.rects.push(args.iter().filter_map(|a| a.as_num()).collect());
                Ok(Value::Void)
            }
            _ => Err(HostError::Halt),
        }
    }
}

/// 動かして、print した行を返す。エラーなら報告を出して失敗する
fn lines(source: &str) -> Vec<String> {
    let mut host = TestHost::default();
    run_with(source, &mut host);
    host.out
}

fn run_with(source: &str, host: &mut TestHost) -> Outcome {
    let program = compile(source, &SPEC).unwrap_or_else(|e| panic!("{}", render(&e, "t.ic", source, &[])));
    match run(&program, host, &RunOptions { max_steps: 5_000_000, seed: 1 }) {
        Ok(outcome) => outcome,
        Err(e) => panic!("{}", render(&[e], "t.ic", source, &host.out)),
    }
}

/// エラーの報告を返す
fn report(source: &str) -> String {
    let mut host = TestHost::default();
    match compile(source, &SPEC) {
        Err(errors) => render(&errors, "t.ic", source, &[]),
        Ok(program) => match run(&program, &mut host, &RunOptions { max_steps: 100_000, seed: 1 }) {
            Err(e) => render(&[e], "t.ic", source, &host.out),
            Ok(_) => panic!("no error"),
        },
    }
}

#[test]
fn arithmetic_and_strings() {
    assert_eq!(lines("print(10 - 4)\nprint(5 + -4)\nprint(2 + 3 * 4)\nprint((2 + 3) * 4)\nprint(7 % 3)\nprint(7 / 2)"), ["6", "1", "14", "20", "1", "3.5"]);
    assert_eq!(lines("print(\"a\" + 1 + \"b\")\nprint(1 + \"2\")\nprint(\"x\", 3, true, void)"), ["a1b", "12", "x 3 true void"]);
    assert_eq!(lines("print(-3 - -2)\nprint(0.1 + 0.2)\nprint(1e3)"), ["-1", "0.30000000000000004", "1000"]);
}

#[test]
fn control_flow() {
    let src = r#"
var total = 0
for (var i = 0; i < 5; i++) {
  if (i == 1) { continue }
  if (i == 4) { break }
  total += i
}
print(total)
var n = 3
while (n > 0) { n--; }
print(n)
for (x in [10, 20]) { print(x) }
for (i in 3) { print("i" + i) }
for (k in {b: 1, a: 2}) { print(k) }
for (c in "ab") { print(c) }
var x = 5
if (x > 9) { print("big") } elif (x > 3) { print("mid") } else { print("small") }
if (x > 9) { print("big") } else if (x > 7) { print("mid") } else { print("small") }
print(x > 3 ? "yes" : "no")
print(0 || "d", 1 && 2, void && 1, !0)
"#;
    assert_eq!(lines(src), ["5", "0", "10", "20", "i0", "i1", "i2", "a", "b", "a", "b", "mid", "small", "yes", "d 2 void true"]);
}

#[test]
fn functions_and_globals() {
    let src = r#"
print(fib(15))
fn fib(n) {
  if (n < 2) { return n }
  return fib(n - 1) + fib(n - 2)
}
var count = 0
fn bump(by) { count += by }
bump(2)
bump(3)
print(count)
fn nothing() { return }
print(nothing())
"#;
    assert_eq!(lines(src), ["610", "5", "void"]);
}

#[test]
fn arrays_and_dicts() {
    let src = r#"
var a = [1, 2, 3]
push(a, 4)
a.push(5)
print(len(a), a.length, a[0], a[4])
a[1] *= 10
print(a)
var p = {x: 1, "y": 2}
p.x += 5
p.z = [1, {k: "v"}]
print(p)
print(p.z[1].k, keys(p), has(p, "x"), has(p, "q"))
var x = 3
var q = {x, name: "n"}
print(q)
print("hello".upper(), "  hi ".trim().length, slice("hello", 1, 3), slice([1, 2, 3, 4], -2))
print(join(split("a,b,c", ","), "-"), find("hello", "l"), find([5, 6], 6), replace("aXbX", "X", "-"))
print(sort([3, 1, 2]), min(4, 2, 8), max([4, 9, 1]), range(2, 5), fixed(3.14159, 2))
print(floor(2.7), ceil(2.1), round(2.5), abs(-3), sqrt(16), pow(2, 10))
print(toJson({a: [1, "x", true, void], b: {c: 1.5}}))
var j = json("{\"a\": [1, 2, {\"b\": null}], \"s\": \"x\\ny\"}")
print(j.a[2], j.s)
print(type(1), type("s"), type([]), type({}), type(void), type(print), type(monkey))
print(ord("A"), chr(97), "あい"[1], len("あい"))
"#;
    assert_eq!(
        lines(src),
        [
            "5 5 1 5",
            "[1, 20, 3, 4, 5]",
            "{x: 6, y: 2, z: [1, {k: \"v\"}]}",
            "v [\"x\", \"y\", \"z\"] true false",
            "{name: \"n\", x: 3}",
            "HELLO 2 el [3, 4]",
            "a-b-c 2 1 a-b-",
            "[1, 2, 3] 2 9 [2, 3, 4] 3.14",
            "2 3 3 3 4 1024",
            "{\"a\":[1,\"x\",true,null],\"b\":{\"c\":1.5}}",
            "{b: void} x\ny",
            "number string array dict void fn bool",
            "65 a い 2",
        ]
    );
}

#[test]
fn multi_line_expressions() {
    let src = r#"
var s = "a" +
  "b"
var t = "c"
  + "d"
var ok = 1 > 0
  && 2 > 1
var list = [
  1,
  2,
]
var d = {
  a: 1,
  b: 2,
}
print(s, t, ok, len(list), d.b)
print(
  "x",
  "y"
)
"#;
    assert_eq!(lines(src), ["ab cd true 2 2", "x y"]);
}

#[test]
fn try_catch() {
    let src = r#"
try {
  var a = [1]
  print(a[5])
} catch (e) {
  print("caught", e.message, e.line)
}
fn risky() { fail("boom") }
fn mid() { risky() }
try { mid() } catch (e) { print(e.message) }
for (i in 3) {
  try {
    if (i == 1) { break }
    print("i", i)
  } catch (e) { print("no") }
}
try { fail("x") } catch { print("anon") }
print("end")
"#;
    assert_eq!(lines(src), ["caught index 5 is out of range (len 1) 4", "boom", "i 0", "anon", "end"]);
}

#[test]
fn host_calls_and_halt() {
    let mut host = TestHost::default();
    let out = run_with("rect(1, 2, 3, 4, RED)\nprint(\"a\")\nstop()\nprint(\"b\")", &mut host);
    assert_eq!(out, Outcome::Halted);
    assert_eq!(host.rects, vec![vec![1.0, 2.0, 3.0, 4.0, 4.0]]);
    assert_eq!(host.out, ["a"]);
}

#[test]
fn monkey_is_a_random_bool() {
    let out = lines("var t = 0\nfor (i in 200) { if (monkey) { t++ } }\nprint(t > 50 && t < 150)");
    assert_eq!(out, ["true"]);
}

#[test]
fn syntax_errors_are_reported_together() {
    let r = report("var x = 5\nif x > 1 { print(1) }\nvar y = 5 5\nthrow \"a\"\nfn f( {\n");
    println!("{r}");
    assert!(r.starts_with("status: syntax_error"));
    assert!(r.contains("errors: 4"));
    assert!(r.contains("if needs parentheses"));
    assert!(r.contains("expected end of line, found number 5"));
    assert!(r.contains("use fail(message)"));
}

#[test]
fn nested_fn_and_misc_checks() {
    let r = report("fn a() {\n  fn b() { }\n}\nbreak\nvar x = 1\nx\n");
    println!("{r}");
    assert!(r.contains("fn 'b' must be declared at the top level") || r.contains("status: syntax_error"));
}

#[test]
fn check_errors() {
    let r = report("var score = 1\nprint(scor)\nrect(1, 2)\nconsole.log(1)\nfoo()\nscore = nothing\n");
    println!("{r}");
    assert!(r.starts_with("status: check_error"));
    assert!(r.contains("undefined variable 'scor'"));
    assert!(r.contains("did you mean 'score'?"));
    assert!(r.contains("rect takes 5 arguments, got 2"));
    assert!(r.contains("usage: rect(x, y, w, h, color)"));
    assert!(r.contains("use print(...)"));
    assert!(r.contains("undefined variable 'foo'"));
}

#[test]
fn runtime_error_report() {
    let src = "var score = 3\nfn update(p) {\n  var s = p.speed\n  return s\n}\nfn main() {\n  var player = {x: 1, sped: 2}\n  update(player)\n}\nmain()\n";
    let r = report(src);
    println!("{r}");
    assert!(r.starts_with("status: runtime_error"));
    assert!(r.contains("dict has no key \"speed\""));
    assert!(r.contains("did you mean \"sped\"?"));
    assert!(r.contains("at: t.ic:3:"));
    assert!(r.contains("stack: update (t.ic:3) <- main (t.ic:8) <- (top level) (t.ic:10)"));
    assert!(r.contains("locals: p={sped: 2, x: 1}"));
    assert!(r.contains("globals: score=3"));
}

#[test]
fn runtime_errors() {
    for (src, want) in [
        ("print(1 / 0)", "division by zero"),
        ("var x\nprint(x + 1)", "cannot use '+' on void and number"),
        ("print(\"a\" - 1)", "cannot use '-' on string and number"),
        ("print([1][3])", "index 3 is out of range"),
        ("var a = [1]\na[1] = 5", "to add an item use push"),
        ("print(undefinedlater)\nvar undefinedlater = 1", "used before it is set"),
        ("fn f(a) { }\nvar g = f\ng(1, 2)", "f takes 1 argument, got 2"),
        ("[1].frob()", "array has no function 'frob'"),
        ("print(1 < \"a\")", "cannot compare number with string"),
        ("fn f() { f() }\nf()", "call depth exceeded"),
        ("var x = 5\nx()", "cannot call number as a function"),
        ("for (a in void) { }", "cannot loop over void"),
    ] {
        let r = report(src);
        assert!(r.contains(want), "{src:?}\nwanted {want:?}\ngot:\n{r}");
    }
}

#[test]
fn timeout() {
    let r = report("while (true) { }");
    assert!(r.starts_with("status: timeout"), "{r}");
}

#[test]
fn error_context_lines() {
    let r = report("var a = 1\nvar b = 2\nprint(a +\n  void)\nvar c = 3\n");
    println!("{r}");
    assert!(r.contains("^"));
}

#[test]
fn documented_syntax_works() {
    let src = r#"
/* block
comment */
var a = 'it\'s'
var d = {x: 1}
print(a, d["x"], "t\tt")
print(a === "it's", 1 !== 2)
for (var i = 0; i < 2; i++) { print(i) }
"#;
    assert_eq!(lines(src), ["it's 1 t\tt", "true true", "0", "1"]);
}
