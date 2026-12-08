//! Hammer VMF files: named blocks holding key/value pairs and more blocks.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Block {
    pub name: String,
    pub kv: Vec<(String, String)>,
    pub children: Vec<Block>,
}

impl Block {
    pub fn new(name: &str) -> Block {
        Block { name: name.to_string(), ..Default::default() }
    }

    pub fn with(mut self, k: &str, v: impl Into<String>) -> Block {
        self.kv.push((k.to_string(), v.into()));
        self
    }

    pub fn add(&mut self, k: &str, v: impl Into<String>) {
        self.kv.push((k.to_string(), v.into()));
    }

    pub fn get(&self, k: &str) -> Option<&str> {
        self.kv.iter().find(|(a, _)| a.eq_ignore_ascii_case(k)).map(|(_, v)| v.as_str())
    }

    pub fn blocks<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Block> + 'a {
        self.children.iter().filter(move |c| c.name.eq_ignore_ascii_case(name))
    }

    pub fn block(&self, name: &str) -> Option<&Block> {
        self.children.iter().find(|c| c.name.eq_ignore_ascii_case(name))
    }

    fn write_into(&self, out: &mut String, depth: usize) {
        let pad = "\t".repeat(depth);
        out.push_str(&pad);
        out.push_str(&self.name);
        out.push('\n');
        out.push_str(&pad);
        out.push_str("{\n");
        for (k, v) in &self.kv {
            out.push_str(&pad);
            out.push_str("\t\"");
            out.push_str(k);
            out.push_str("\" \"");
            out.push_str(v);
            out.push_str("\"\n");
        }
        for c in &self.children {
            c.write_into(out, depth + 1);
        }
        out.push_str(&pad);
        out.push_str("}\n");
    }
}

pub fn write(blocks: &[Block]) -> String {
    let mut s = String::with_capacity(1 << 20);
    for b in blocks {
        b.write_into(&mut s, 0);
    }
    s
}

/// The blocks with Hammer's "hidden" wrappers taken off (hidden entities at the top level,
/// hidden solids inside the world and entities), for reading what a VMF holds.
pub fn flatten_hidden(blocks: Vec<Block>) -> Vec<Block> {
    fn inner(b: &mut Block) {
        let kids = std::mem::take(&mut b.children);
        for c in kids {
            if c.name.eq_ignore_ascii_case("hidden") {
                b.children.extend(c.children);
            } else {
                b.children.push(c);
            }
        }
    }
    let mut out = Vec::with_capacity(blocks.len());
    for b in blocks {
        if b.name.eq_ignore_ascii_case("hidden") {
            out.extend(b.children);
        } else {
            out.push(b);
        }
    }
    for b in out.iter_mut() {
        if b.name.eq_ignore_ascii_case("world") || b.name.eq_ignore_ascii_case("entity") {
            inner(b);
        }
    }
    out
}

/// Parse VMF text (also any KeyValues text with the same shape).
pub fn parse(text: &str) -> Vec<Block> {
    let b = text.trim_start_matches('\u{feff}').as_bytes();
    let mut i = 0;
    let mut stack: Vec<Block> = vec![Block::default()];
    let mut pending: Option<String> = None;
    let token = |i: &mut usize| -> Option<String> {
        // quoted or bare word starting at b[*i]
        if b[*i] == b'"' {
            let start = *i + 1;
            let mut j = start;
            while j < b.len() && b[j] != b'"' {
                j += 1;
            }
            *i = j + 1;
            Some(String::from_utf8_lossy(&b[start..j.min(b.len())]).into_owned())
        } else {
            let start = *i;
            let mut j = start;
            while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'{' && b[j] != b'}' && b[j] != b'"' {
                j += 1;
            }
            *i = j;
            Some(String::from_utf8_lossy(&b[start..j]).into_owned())
        }
    };
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if c == b'{' {
            stack.push(Block { name: pending.take().unwrap_or_default(), ..Default::default() });
            i += 1;
        } else if c == b'}' {
            if let Some(k) = pending.take() {
                if let Some(top) = stack.last_mut() {
                    top.kv.push((k, String::new()));
                }
            }
            if stack.len() > 1 {
                let done = stack.pop().unwrap();
                stack.last_mut().unwrap().children.push(done);
            }
            i += 1;
        } else {
            let Some(t) = token(&mut i) else { break };
            match pending.take() {
                None => pending = Some(t),
                Some(k) => stack.last_mut().unwrap().kv.push((k, t)),
            }
        }
    }
    while stack.len() > 1 {
        let done = stack.pop().unwrap();
        stack.last_mut().unwrap().children.push(done);
    }
    stack.pop().map(|r| r.children).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let mut w = Block::new("world").with("id", "1").with("classname", "worldspawn");
        let mut s = Block::new("solid").with("id", "2");
        s.children.push(Block::new("side").with("plane", "(0 0 0) (1 0 0) (1 1 0)"));
        w.children.push(s);
        let text = write(&[Block::new("versioninfo").with("formatversion", "100"), w.clone()]);
        let back = parse(&text);
        assert_eq!(back.len(), 2);
        assert_eq!(back[1], w);
        assert_eq!(back[1].block("solid").unwrap().block("side").unwrap().get("plane"), Some("(0 0 0) (1 0 0) (1 1 0)"));
    }
}
