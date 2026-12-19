//! Inputs for tests that a parser of what comes from outside (Claude Code's stream, its
//! transcripts, settings and schedules a person or an agent wrote) never panics: random strings
//! over the characters parsers split on, and real samples cut, spliced and with their JSON
//! values swapped for others. std only: a seeded xorshift, so a failure comes back each run.

use serde_json::{Value, json};

pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

const PIECES: &[&str] = &[
    "\n", " ", "\t", "\r", ":", ",", ".", "-", "+", "/", "\\", "\"", "{", "}", "[", "]", "0", "9", "00", "12:30", "24:61", "-1", "99999999999999999999", "a", "é", "日本", "שלום", "🦊", "\u{0}", "\u{1e}",
    "every", "in", "at", "m", "h", "d", "w", "weekdays", "weekends", "mon", "tomorrow", "daily", "<command-", "[loom]", "[MESSAGE FROM NON-USER SOURCE - NOT USER INPUT]",
];

fn string(rng: &mut Rng) -> String {
    (0..rng.below(12)).map(|_| PIECES[rng.below(PIECES.len())]).collect()
}

/// A char boundary of `s`, at random.
fn cut(s: &str, rng: &mut Rng) -> usize {
    let ends: Vec<usize> = s.char_indices().map(|(i, _)| i).chain([s.len()]).collect();
    ends[rng.below(ends.len())]
}

/// `count` random strings, then each sample cut, with a piece put in it, and spliced with
/// another.
pub fn strings(samples: &[&str], count: usize) -> Vec<String> {
    let mut rng = Rng::new(count as u64 ^ 0x5eed);
    let mut out: Vec<String> = (0..count).map(|_| string(&mut rng)).collect();
    for (i, sample) in samples.iter().enumerate() {
        for _ in 0..count / samples.len().max(1) {
            let at = cut(sample, &mut rng);
            out.push(sample[..at].to_owned());
            out.push(format!("{}{}{}", &sample[..at], PIECES[rng.below(PIECES.len())], &sample[at..]));
            let other = samples[(i + 1 + rng.below(samples.len())) % samples.len()];
            out.push(format!("{}{}", &sample[..at], &other[cut(other, &mut rng)..]));
        }
    }
    out
}

fn scalar(rng: &mut Rng) -> Value {
    match rng.below(12) {
        0 => Value::Null,
        1 => true.into(),
        2 => false.into(),
        3 => (-1).into(),
        4 => 0.into(),
        5 => u64::MAX.into(),
        6 => i64::MIN.into(),
        7 => 1.5.into(),
        8 => json!({}),
        9 => json!([]),
        _ => string(rng).into(),
    }
}

/// `v` with some of its values swapped for others of any kind, some keys dropped and some
/// strings cut.
pub fn mutate(v: &Value, rng: &mut Rng) -> Value {
    if rng.below(6) == 0 {
        return scalar(rng);
    }
    match v {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, x) in map {
                if rng.below(8) != 0 {
                    out.insert(k.clone(), mutate(x, rng));
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => {
            let mut out = Vec::new();
            for x in items {
                if rng.below(8) != 0 {
                    out.push(mutate(x, rng));
                }
            }
            Value::Array(out)
        }
        Value::String(s) => {
            let at = cut(s, rng);
            Value::String(format!("{}{}{}", &s[..at], PIECES[rng.below(PIECES.len())], &s[cut(s, rng).max(at)..]))
        }
        other => other.clone(),
    }
}

/// `count` mutations of each sample, the samples themselves first.
pub fn values(samples: &[Value], count: usize) -> Vec<Value> {
    let mut rng = Rng::new(count as u64 ^ 0xf00d);
    let mut out = samples.to_vec();
    for sample in samples {
        out.extend((0..count).map(|_| mutate(sample, &mut rng)));
    }
    out
}
