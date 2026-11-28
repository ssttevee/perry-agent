//! Fake data. The data is deterministic so that runs are repeatable.

use gpui::SharedString;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    User,
    Assistant,
}

#[derive(Clone, Debug)]
pub enum Block {
    Text(String),
    Code(String),
}

#[derive(Clone, Debug)]
pub struct Message {
    pub role: Role,
    pub blocks: Vec<Block>,
}

/// A small linear congruential generator. It avoids a `rand` dependency.
pub struct Lcg(pub u64);

impl Lcg {
    pub fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

const WORDS: &[&str] = &[
    "session",
    "runner",
    "workspace",
    "project",
    "agent",
    "tool",
    "call",
    "stream",
    "token",
    "prompt",
    "steer",
    "follow-up",
    "worktree",
    "branch",
    "commit",
    "server",
    "client",
    "event",
    "buffer",
    "resync",
    "schedule",
    "config",
    "layer",
    "secret",
    "proxy",
    "container",
    "model",
    "thinking",
    "message",
    "output",
    "error",
    "retry",
    "cache",
    "socket",
    "update",
    "render",
];

const CODE_LINES: &[&str] = &[
    "fn main() -> anyhow::Result<()> {",
    "    let runner = Runner::spawn(config).await?;",
    "    while let Some(event) = runner.next_event().await {",
    "        tracing::info!(?event, \"got event\");",
    "        buffer.push(event);",
    "    }",
    "    Ok(())",
    "}",
    "// A long line to test horizontal overflow: the quick brown fox jumps over the lazy dog 0123456789",
    "struct Session { id: Uuid, title: String, status: Status }",
];

const CJK: &[&str] = &[
    "日本語の入力テストです。",
    "这是一个中文显示测试。",
    "한국어 표시 테스트입니다.",
    "Emoji test: 🙂🚀✅",
];

pub fn sentence(rng: &mut Lcg) -> String {
    let n = 5 + rng.below(14) as usize;
    let mut s = String::new();
    for i in 0..n {
        let w = WORDS[rng.below(WORDS.len() as u64) as usize];
        if i == 0 {
            let mut c = w.chars();
            if let Some(f) = c.next() {
                s.extend(f.to_uppercase());
                s.push_str(c.as_str());
            }
        } else {
            s.push(' ');
            s.push_str(w);
        }
    }
    s.push('.');
    s
}

pub fn generate_messages(count: usize) -> Vec<Message> {
    let mut rng = Lcg(42);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let role = if i % 2 == 0 {
            Role::User
        } else {
            Role::Assistant
        };
        let mut blocks = Vec::new();
        let paragraphs = match role {
            Role::User => 1 + rng.below(2),
            Role::Assistant => 1 + rng.below(4),
        };
        for _ in 0..paragraphs {
            let sentences = 1 + rng.below(5);
            let mut text = String::new();
            for _ in 0..sentences {
                if !text.is_empty() {
                    text.push(' ');
                }
                text.push_str(&sentence(&mut rng));
            }
            blocks.push(Block::Text(text));
        }
        if role == Role::Assistant && rng.below(3) == 0 {
            let lines = 3 + rng.below(14);
            let mut code = String::new();
            for l in 0..lines {
                if l > 0 {
                    code.push('\n');
                }
                code.push_str(CODE_LINES[rng.below(CODE_LINES.len() as u64) as usize]);
            }
            blocks.push(Block::Code(code));
        }
        if i % 97 == 0 {
            blocks.push(Block::Text(CJK[(i / 97) % CJK.len()].to_string()));
        }
        out.push(Message { role, blocks });
    }
    out
}

pub fn session_titles(count: usize) -> Vec<SharedString> {
    let mut rng = Lcg(7);
    (0..count)
        .map(|i| {
            let a = WORDS[rng.below(WORDS.len() as u64) as usize];
            let b = WORDS[rng.below(WORDS.len() as u64) as usize];
            SharedString::from(format!("Session {:02}: {a} {b}", i + 1))
        })
        .collect()
}

/// The words that the fake stream appends to the last message.
pub fn stream_delta(tick: u64) -> String {
    let w = WORDS[(tick as usize * 7) % WORDS.len()];
    if tick % 40 == 39 {
        format!("{w}.\n\n")
    } else {
        format!("{w} ")
    }
}
