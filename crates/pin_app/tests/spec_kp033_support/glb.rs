//! A minimal GLB editor for the texture test (REQ-VIS-003): split a binary
//! glTF into its JSON and BIN chunks, edit the JSON with a small value type,
//! and join them again. pin_app has no JSON crate and `pin_tablegen`'s glb
//! writer is crate-private, so the test patches the generated
//! `playfield.glb` itself (docs/DECISIONS.md "#114 KP-033 (tester) — Texture
//! scene built by patching the generated playfield.glb").

/// A JSON value (object keys keep their file order).
#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    /// `null`.
    Null,
    /// `true` / `false`.
    Bool(bool),
    /// A number, kept as its source text.
    Num(String),
    /// A string.
    Str(String),
    /// An array.
    Arr(Vec<Json>),
    /// An object, in key order of the source.
    Obj(Vec<(String, Json)>),
}

impl Json {
    /// Parses JSON text (panics on malformed input: the input is the
    /// generator's own output).
    pub fn parse(s: &str) -> Json {
        let b = s.as_bytes();
        let mut i = 0;
        let v = value(b, &mut i);
        ws(b, &mut i);
        assert_eq!(i, b.len(), "trailing JSON");
        v
    }

    /// Serialises compactly.
    pub fn to_text(&self) -> String {
        let mut o = String::new();
        self.write(&mut o);
        o
    }

    fn write(&self, o: &mut String) {
        match self {
            Json::Null => o.push_str("null"),
            Json::Bool(b) => o.push_str(if *b { "true" } else { "false" }),
            Json::Num(n) => o.push_str(n),
            Json::Str(s) => write_str(s, o),
            Json::Arr(a) => {
                o.push('[');
                for (k, v) in a.iter().enumerate() {
                    if k > 0 {
                        o.push(',');
                    }
                    v.write(o);
                }
                o.push(']');
            }
            Json::Obj(m) => {
                o.push('{');
                for (k, (key, v)) in m.iter().enumerate() {
                    if k > 0 {
                        o.push(',');
                    }
                    write_str(key, o);
                    o.push(':');
                    v.write(o);
                }
                o.push('}');
            }
        }
    }

    /// The member `key` of an object.
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// The member `key` of an object, mutable.
    pub fn get_mut(&mut self, key: &str) -> Option<&mut Json> {
        match self {
            Json::Obj(m) => m.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// Sets (or appends) member `key`.
    pub fn set(&mut self, key: &str, v: Json) {
        if let Json::Obj(m) = self {
            if let Some(slot) = m.iter_mut().find(|(k, _)| k == key) {
                slot.1 = v;
            } else {
                m.push((key.to_string(), v));
            }
        } else {
            panic!("set {key} on a non-object");
        }
    }

    /// Removes member `key` (if present).
    pub fn remove(&mut self, key: &str) {
        if let Json::Obj(m) = self {
            m.retain(|(k, _)| k != key);
        }
    }

    /// The elements of an array.
    pub fn arr(&self) -> &[Json] {
        match self {
            Json::Arr(a) => a,
            _ => &[],
        }
    }

    /// The elements of an array, mutable.
    pub fn arr_mut(&mut self) -> &mut Vec<Json> {
        match self {
            Json::Arr(a) => a,
            _ => panic!("not an array"),
        }
    }

    /// A string value.
    pub fn str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }

    /// A number value as `usize`.
    pub fn index(&self) -> Option<usize> {
        match self {
            Json::Num(n) => n.parse().ok(),
            _ => None,
        }
    }

    /// A number.
    pub fn num(v: f64) -> Json {
        Json::Num(format!("{v}"))
    }
}

fn write_str(s: &str, o: &mut String) {
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
}

fn ws(b: &[u8], i: &mut usize) {
    while *i < b.len() && matches!(b[*i], b' ' | b'\n' | b'\r' | b'\t') {
        *i += 1;
    }
}

fn value(b: &[u8], i: &mut usize) -> Json {
    ws(b, i);
    match b[*i] {
        b'{' => {
            *i += 1;
            let mut m = Vec::new();
            ws(b, i);
            if b[*i] == b'}' {
                *i += 1;
                return Json::Obj(m);
            }
            loop {
                ws(b, i);
                let k = string(b, i);
                ws(b, i);
                assert_eq!(b[*i], b':');
                *i += 1;
                let v = value(b, i);
                m.push((k, v));
                ws(b, i);
                match b[*i] {
                    b',' => *i += 1,
                    b'}' => {
                        *i += 1;
                        return Json::Obj(m);
                    }
                    c => panic!("JSON: unexpected {}", c as char),
                }
            }
        }
        b'[' => {
            *i += 1;
            let mut a = Vec::new();
            ws(b, i);
            if b[*i] == b']' {
                *i += 1;
                return Json::Arr(a);
            }
            loop {
                a.push(value(b, i));
                ws(b, i);
                match b[*i] {
                    b',' => *i += 1,
                    b']' => {
                        *i += 1;
                        return Json::Arr(a);
                    }
                    c => panic!("JSON: unexpected {}", c as char),
                }
            }
        }
        b'"' => Json::Str(string(b, i)),
        b't' => {
            *i += 4;
            Json::Bool(true)
        }
        b'f' => {
            *i += 5;
            Json::Bool(false)
        }
        b'n' => {
            *i += 4;
            Json::Null
        }
        _ => {
            let s = *i;
            while *i < b.len() && matches!(b[*i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                *i += 1;
            }
            Json::Num(String::from_utf8(b[s..*i].to_vec()).unwrap())
        }
    }
}

fn string(b: &[u8], i: &mut usize) -> String {
    assert_eq!(b[*i], b'"');
    *i += 1;
    let mut out = Vec::new();
    while b[*i] != b'"' {
        if b[*i] == b'\\' {
            *i += 1;
            match b[*i] {
                b'n' => out.push(b'\n'),
                b't' => out.push(b'\t'),
                b'r' => out.push(b'\r'),
                b'b' => out.push(8),
                b'f' => out.push(12),
                b'u' => {
                    let h = std::str::from_utf8(&b[*i + 1..*i + 5]).unwrap();
                    let c = char::from_u32(u32::from_str_radix(h, 16).unwrap()).unwrap_or('?');
                    let mut t = [0u8; 4];
                    out.extend_from_slice(c.encode_utf8(&mut t).as_bytes());
                    *i += 4;
                }
                c => out.push(c),
            }
        } else {
            out.push(b[*i]);
        }
        *i += 1;
    }
    *i += 1;
    String::from_utf8(out).unwrap()
}

/// A GLB split into its JSON and (optional) BIN chunk.
pub struct Glb {
    /// The JSON chunk.
    pub json: Json,
    /// The BIN chunk.
    pub bin: Option<Vec<u8>>,
}

fn u32_at(b: &[u8], o: usize) -> usize {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as usize
}

impl Glb {
    /// Splits GLB bytes.
    pub fn parse(bytes: &[u8]) -> Glb {
        assert_eq!(&bytes[0..4], b"glTF", "not a GLB");
        let jlen = u32_at(bytes, 12);
        assert_eq!(&bytes[16..20], b"JSON");
        let json = Json::parse(std::str::from_utf8(&bytes[20..20 + jlen]).unwrap());
        let mut o = 20 + jlen;
        let bin = (o + 8 <= bytes.len()).then(|| {
            let blen = u32_at(bytes, o);
            assert_eq!(&bytes[o + 4..o + 8], b"BIN\0");
            o += 8;
            bytes[o..o + blen].to_vec()
        });
        Glb { json, bin }
    }

    /// Joins the chunks into GLB bytes (JSON padded with spaces, BIN with
    /// zeros, to 4 bytes).
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut j = self.json.to_text().into_bytes();
        while !j.len().is_multiple_of(4) {
            j.push(b' ');
        }
        let mut out = Vec::new();
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(j.len() as u32).to_le_bytes());
        out.extend_from_slice(b"JSON");
        out.extend_from_slice(&j);
        if let Some(bin) = &self.bin {
            let mut b = bin.clone();
            while !b.len().is_multiple_of(4) {
                b.push(0);
            }
            out.extend_from_slice(&(b.len() as u32).to_le_bytes());
            out.extend_from_slice(b"BIN\0");
            out.extend_from_slice(&b);
        }
        let total = out.len() as u32;
        out[8..12].copy_from_slice(&total.to_le_bytes());
        out
    }

    /// Index of the material called `name`.
    pub fn material_index(&self, name: &str) -> Option<usize> {
        self.json
            .get("materials")?
            .arr()
            .iter()
            .position(|m| m.get("name").and_then(Json::str) == Some(name))
    }

    /// The mesh index of the node called `name`.
    pub fn node_mesh(&self, name: &str) -> Option<usize> {
        self.json
            .get("nodes")?
            .arr()
            .iter()
            .find(|n| n.get("name").and_then(Json::str) == Some(name))?
            .get("mesh")?
            .index()
    }

    /// Points every primitive of mesh `mesh` at material `material`.
    pub fn set_mesh_material(&mut self, mesh: usize, material: usize) {
        let meshes = self.json.get_mut("meshes").expect("meshes").arr_mut();
        for p in meshes[mesh]
            .get_mut("primitives")
            .expect("primitives")
            .arr_mut()
        {
            p.set("material", Json::Num(material.to_string()));
        }
    }

    /// Material `index`'s `pbrMetallicRoughness` object.
    pub fn pbr_mut(&mut self, index: usize) -> &mut Json {
        let mats = self.json.get_mut("materials").expect("materials").arr_mut();
        let m = &mut mats[index];
        if m.get("pbrMetallicRoughness").is_none() {
            m.set("pbrMetallicRoughness", Json::Obj(Vec::new()));
        }
        m.get_mut("pbrMetallicRoughness").unwrap()
    }

    /// The `uri` of the image `material`'s base colour texture uses.
    pub fn base_color_uri(&self, material: usize) -> Option<String> {
        let m = &self.json.get("materials")?.arr()[material];
        let tex = m
            .get("pbrMetallicRoughness")?
            .get("baseColorTexture")?
            .get("index")?
            .index()?;
        let src = self.json.get("textures")?.arr()[tex]
            .get("source")?
            .index()?;
        let img = &self.json.get("images")?.arr()[src];
        img.get("uri").and_then(Json::str).map(String::from)
    }
}
