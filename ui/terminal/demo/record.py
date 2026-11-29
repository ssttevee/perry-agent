#!/usr/bin/env python3
"""Make demo/capture.bin: a recorded byte stream for the web demo of perry-terminal.

Part 1 is text with colors, attributes, wide characters and a long output (for the scrollback).
Part 2 is a real `vim` session (full-screen program, alternate screen) at 80x24, recorded on a PTY.
The file is checked in, so the demo needs no vim. Run again only to change the capture:
    python3 ui/terminal/demo/record.py
"""
import fcntl, os, pty, select, struct, sys, termios, time

COLS, ROWS = 80, 24
out = bytearray()
E = "\x1b"

def w(s):
    out.extend(s.encode())

w(f"{E}[1mPerry terminal demo{E}[0m  (libghostty-vt in GPUI)\r\n\r\n")
w("16 colors: ")
for i in range(8):
    w(f"{E}[{30+i}m██{E}[0m")
for i in range(8):
    w(f"{E}[{90+i}m██{E}[0m")
w("\r\n256 colors: ")
for i in range(16, 232, 6):
    w(f"{E}[48;5;{i}m {E}[0m")
w("\r\ntruecolor: ")
for i in range(0, 64):
    r, g, b = 255 - i * 4, i * 4, 128
    w(f"{E}[48;2;{r};{g};{b}m {E}[0m")
w("\r\n")
w(f"{E}[1mbold{E}[0m {E}[3mitalic{E}[0m {E}[2mfaint{E}[0m {E}[4munderline{E}[0m {E}[4:3mcurly{E}[0m "
  f"{E}[9mstrike{E}[0m {E}[7minverse{E}[0m {E}[1;3;4;38;5;208mall together{E}[0m\r\n")
w("wide: 中文字符 日本語 한글 \U0001f600 \U0001f680 café é\r\n")
w("box: ┌───┬───┐ │ a │ b │ └───┴───┘\r\n\r\n")
for i in range(1, 61):
    w(f"scrollback line {i:02d} " + "." * (i % 40) + "\r\n")
w("\r\nStarting vim ...\r\n")

# Part 2: record vim.
src = "/tmp/perry-terminal-demo.rs"
with open(src, "w") as f:
    f.write('''use std::collections::HashMap;

/// Count the words of a text.
fn count_words(text: &str) -> HashMap<&str, usize> {
    let mut counts = HashMap::new();
    for word in text.split_whitespace() {
        *counts.entry(word).or_insert(0) += 1;
    }
    counts
}

fn main() {
    let counts = count_words("the quick brown fox jumps over the lazy dog the end");
    let mut words: Vec<_> = counts.into_iter().collect();
    words.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    for (word, n) in words {
        println!("{word}: {n}");
    }
}
''')
pid, fd = pty.fork()
if pid == 0:
    os.environ["TERM"] = "xterm-256color"
    os.execvp("vim", ["vim", "-u", "NONE", "-N", "-n", "--noplugin", "-c", "syntax on",
                      "-c", "set number ruler showcmd laststatus=2 background=dark", "-c", "5", src])
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))
end = time.time() + 3
last = time.time()
while time.time() < end:
    r, _, _ = select.select([fd], [], [], 0.2)
    if r:
        try:
            data = os.read(fd, 65536)
        except OSError:
            break
        if not data:
            break
        out.extend(data)
        last = time.time()
    elif time.time() - last > 0.8:
        break
os.kill(pid, 9)
os.waitpid(pid, 0)
here = os.path.dirname(os.path.abspath(__file__))
with open(os.path.join(here, "capture.bin"), "wb") as f:
    f.write(out)
print(f"wrote capture.bin: {len(out)} bytes", file=sys.stderr)
