//! ホスト（画面やファイルを持つアプリ）とのつなぎ目

use crate::value::Value;
use alloc::format;
use alloc::string::String;

/// スクリプトのエラー。`try` で受け取れる
#[derive(Clone, Debug)]
pub struct ScriptError {
    pub message: String,
    pub hint: Option<String>,
}

impl ScriptError {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), hint: None }
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

impl From<&str> for ScriptError {
    fn from(message: &str) -> Self {
        Self::new(message)
    }
}

pub enum HostError {
    Error(ScriptError),
    /// 実行をここで終える（headless の台本が終わったときなど）
    Halt,
}

impl From<ScriptError> for HostError {
    fn from(error: ScriptError) -> Self {
        HostError::Error(error)
    }
}

pub trait Host {
    /// print の出力
    fn print(&mut self, text: &str);

    /// ホストの組み込み関数を呼ぶ。`index` は、コンパイル時に渡した表の何番目か
    fn call(&mut self, index: usize, args: &[Value]) -> Result<Value, HostError>;
}

/// 乱数（xorshift64*）
pub struct Rng(pub u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(if seed == 0 { 0x9E37_79B9_7F4A_7C15 } else { seed })
    }

    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// 0 以上 1 未満
    pub fn float(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn wrong_type(name: &str, want: &str, got: &Value) -> ScriptError {
    let error = ScriptError::new(format!("{name} must be {want}, got {}", got.type_name()));
    match got {
        Value::Void | Value::Undef => error.hint("the value is void: it was never set, or a function returned nothing"),
        _ => error,
    }
}

/// i 番目の引数を数として読む。`name` は「rect x」のような、エラーに出す名前
pub fn num(args: &[Value], i: usize, name: &str) -> Result<f64, ScriptError> {
    match args.get(i) {
        Some(Value::Num(n)) => Ok(*n),
        Some(other) => Err(wrong_type(name, "a number", other)),
        None => Err(ScriptError::new(format!("{name} is missing"))),
    }
}

pub fn string<'a>(args: &'a [Value], i: usize, name: &str) -> Result<&'a str, ScriptError> {
    match args.get(i) {
        Some(Value::Str(s)) => Ok(s),
        Some(other) => Err(wrong_type(name, "a string", other)),
        None => Err(ScriptError::new(format!("{name} is missing"))),
    }
}

/// 整数として読む（小数は切り捨てる）
pub fn int(args: &[Value], i: usize, name: &str) -> Result<i64, ScriptError> {
    let n = num(args, i, name)?;
    if n.is_nan() {
        return Err(ScriptError::new(format!("{name} is not a number (nan)")));
    }
    Ok(libm::trunc(n).clamp(i64::MIN as f64, i64::MAX as f64) as i64)
}
