//! A deterministic demo host used by the CLIs and benchmarks. Real games
//! implement [`super::Host`] themselves.

use super::bytecode::Value;
use super::vm::Host;
use std::rc::Rc;

/// Records every host call and implements a few gameplay-flavoured hooks:
/// `log(x)`, `spawn(kind, n)`, `damage(target, amount)`, `rand(n)`, `time()`, `name()`, `noop()` and any `ui_*(text)`.
#[derive(Debug, Default)]
pub struct DemoHost {
    pub seed: u64,
    pub tick: u64,
    pub log: Vec<String>,
    pub calls: u64,
}

impl DemoHost {
    pub fn new(seed: u64) -> Self {
        DemoHost {
            seed: seed.max(1),
            ..Default::default()
        }
    }

    fn next(&mut self) -> u64 {
        // xorshift64*: deterministic, dependency-free
        self.seed ^= self.seed >> 12;
        self.seed ^= self.seed << 25;
        self.seed ^= self.seed >> 27;
        self.seed.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

fn num(args: &[Value], i: usize) -> Result<f64, String> {
    match args.get(i) {
        Some(Value::Num(n)) => Ok(*n),
        Some(v) => Err(format!(
            "argument {} must be a number, got {}",
            i + 1,
            v.type_name()
        )),
        None => Err(format!("missing argument {}", i + 1)),
    }
}

impl Host for DemoHost {
    fn call(&mut self, name: &str, args: &[Value]) -> Result<Value, String> {
        self.calls += 1;
        match name {
            "log" => {
                let line = args
                    .iter()
                    .map(|a| a.to_string())
                    .collect::<Vec<_>>()
                    .join(" ");
                if self.log.len() < 10_000 {
                    self.log.push(line);
                }
                Ok(Value::Nil)
            }
            "spawn" => {
                let n = num(args, 1)?;
                if self.log.len() < 10_000 {
                    self.log.push(format!("spawn {} x{}", args[0], n));
                }
                Ok(Value::Num(n))
            }
            "damage" => {
                let amount = num(args, 1)?;
                Ok(Value::Num(amount.max(0.0).floor()))
            }
            "rand" => {
                let n = num(args, 0)?.max(1.0) as u64;
                Ok(Value::Num((self.next() % n) as f64))
            }
            "time" => {
                self.tick += 1;
                Ok(Value::Num(self.tick as f64))
            }
            "name" => Ok(Value::Str(Rc::new("demo".into()))),
            "noop" => Ok(Value::Nil),
            ui if ui.starts_with("ui_") => {
                if self.log.len() < 10_000 {
                    let text = args.first().map(|a| a.to_string()).unwrap_or_default();
                    self.log.push(format!("{ui} {text}"));
                }
                Ok(Value::Nil)
            }
            _ => Err(format!("unknown host function '{name}'")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rand_is_deterministic() {
        let mut a = DemoHost::new(7);
        let mut b = DemoHost::new(7);
        for _ in 0..10 {
            let x = a.call("rand", &[Value::Num(100.0)]).unwrap();
            assert_eq!(x, b.call("rand", &[Value::Num(100.0)]).unwrap());
        }
    }

    #[test]
    fn unknown_calls_fail() {
        assert!(DemoHost::new(1).call("format_disk", &[]).is_err());
    }
}
