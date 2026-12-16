use std::{fs, io, ops::Range, path::Path};

pub type Fields = Vec<Field>;

pub struct Field {
    pub key: String,
    value: Value,
}

enum Value {
    Text(String, Range<usize>),
    Object(Fields, usize),
}

impl Field {
    pub fn text(&self) -> Option<&str> {
        match &self.value {
            Value::Text(value, _) => Some(value),
            Value::Object(..) => None,
        }
    }

    pub fn object(&self) -> Option<&Fields> {
        match &self.value {
            Value::Object(fields, _) => Some(fields),
            Value::Text(..) => None,
        }
    }
}

pub fn find<'a>(fields: &'a Fields, key: &str) -> Option<&'a Field> {
    fields
        .iter()
        .rev()
        .find(|field| field.key.eq_ignore_ascii_case(key))
}

pub fn object<'a>(fields: &'a Fields, path: &[&str]) -> Option<&'a Fields> {
    path.iter()
        .try_fold(fields, |node, key| find(node, key)?.object())
}

pub fn text<'a>(fields: &'a Fields, key: &str) -> Option<&'a str> {
    find(fields, key)?.text()
}

pub fn load(path: &Path) -> io::Result<Fields> {
    parse(&fs::read_to_string(path)?).map_err(io::Error::other)
}

pub fn parse(source: &str) -> Result<Fields, &'static str> {
    let start = if source.starts_with('\u{feff}') { 3 } else { 0 };
    let mut parser = Parser {
        source,
        index: start,
    };
    parser.read_fields(0).map(|(fields, _)| fields)
}

struct Parser<'a> {
    source: &'a str,
    index: usize,
}

impl Parser<'_> {
    fn rest(&self) -> &str {
        &self.source[self.index..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn skip_space(&mut self) {
        loop {
            self.index = self.source.len() - self.rest().trim_start().len();
            if self.rest().starts_with("//") {
                self.index += self.rest().find('\n').unwrap_or(self.rest().len());
            } else {
                break;
            }
        }
    }

    fn read_fields(&mut self, depth: usize) -> Result<(Fields, usize), &'static str> {
        if depth > 64 {
            return Err("Steam configuration has too many nested sections");
        }
        let mut fields = Vec::new();
        loop {
            self.skip_space();
            match self.peek() {
                None if depth == 0 => return Ok((fields, self.index)),
                Some('}') if depth > 0 => {
                    self.index += 1;
                    return Ok((fields, self.index - 1));
                }
                None | Some('}') => return Err("Unbalanced Steam configuration"),
                _ => {}
            }
            let (key, _) = self.read_text()?;
            self.skip_space();
            let value = if self.peek() == Some('{') {
                self.index += 1;
                let (children, end) = self.read_fields(depth + 1)?;
                Value::Object(children, end)
            } else {
                let (value, span) = self.read_text()?;
                Value::Text(value, span)
            };
            fields.push(Field { key, value });
            self.skip_space();
            if self.peek() == Some('[') {
                self.index += self
                    .rest()
                    .find(']')
                    .ok_or("Invalid Steam configuration condition")?
                    + 1;
            }
        }
    }

    fn read_text(&mut self) -> Result<(String, Range<usize>), &'static str> {
        let start = self.index;
        if self.peek() == Some('"') {
            self.index += 1;
            let mut value = String::new();
            while let Some(character) = self.peek() {
                self.index += character.len_utf8();
                match character {
                    '"' => return Ok((value, start..self.index)),
                    '\\' if matches!(self.peek(), Some('"' | '\\')) => {
                        let escaped = self.peek().unwrap();
                        self.index += 1;
                        value.push(escaped);
                    }
                    other => value.push(other),
                }
            }
            return Err("Unterminated string in Steam configuration");
        }
        while let Some(character) = self.peek() {
            if character.is_whitespace() || matches!(character, '{' | '}' | '"') {
                break;
            }
            self.index += character.len_utf8();
        }
        if start == self.index {
            return Err("Missing value in Steam configuration");
        }
        Ok((self.source[start..self.index].to_owned(), start..self.index))
    }
}

fn quoted(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

pub fn set(source: &str, path: &[&str], value: &str) -> Result<String, &'static str> {
    let root = parse(source)?;
    let mut fields = &root;
    let mut end = source.len();
    for (index, key) in path.iter().enumerate() {
        let last = index + 1 == path.len();
        if let Some(field) = find(fields, key) {
            match &field.value {
                Value::Text(_, span) if last => {
                    let mut result = source.to_owned();
                    result.replace_range(span.clone(), &quoted(value));
                    return Ok(result);
                }
                Value::Object(children, close) if !last => {
                    fields = children;
                    end = *close;
                }
                _ => return Err("Unexpected section in Steam configuration"),
            }
        } else {
            let indent = |level| "\t".repeat(level);
            let mut addition = String::from("\n");
            for (level, branch) in path[index..path.len() - 1].iter().enumerate() {
                let tabs = indent(level + index);
                addition.push_str(&format!("{tabs}{}\n{tabs}{{\n", quoted(branch)));
            }
            addition.push_str(&format!(
                "{}{}\t\t{}\n",
                indent(path.len() - 1),
                quoted(path.last().unwrap()),
                quoted(value)
            ));
            for level in (index..path.len() - 1).rev() {
                addition.push_str(&format!("{}}}\n", indent(level)));
            }
            addition.push_str(&indent(index.saturating_sub(1)));
            let mut result = source.to_owned();
            result.insert_str(end, &addition);
            return Ok(result);
        }
    }
    Err("No Steam configuration field was selected")
}

pub fn atomic_write(path: &Path, content: &[u8]) -> io::Result<()> {
    use io::Write;
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("Missing parent directory"))?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    if let Ok(metadata) = fs::metadata(path) {
        file.as_file().set_permissions(metadata.permissions())?;
    }
    file.write_all(content)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_library_paths_comments_and_literal_backslashes() {
        let source = r#"
            // Steam writes both old-style string paths and nested library entries.
            "LibraryFolders" {
                "0" "D:\\Games\\Steam"
                "1" { "Path" "/mnt/Steam Library" "apps" { "42" "100" } }
                "2" "E:\Library" [WIN32]
            }"#;
        let fields = parse(source).unwrap();
        let libraries = object(&fields, &["libraryfolders"]).unwrap();
        assert_eq!(text(libraries, "0"), Some(r"D:\Games\Steam"));
        assert_eq!(text(libraries, "2"), Some(r"E:\Library"));
        let library = object(libraries, &["1"]).unwrap();
        assert_eq!(text(library, "path"), Some("/mnt/Steam Library"));
        assert_eq!(text(object(library, &["apps"]).unwrap(), "42"), Some("100"));
        assert!(parse(r#""AppState" { "name" "truncated"#).is_err());
    }

    #[test]
    fn updates_only_the_selected_account_value() {
        let original = "\u{feff}// existing comment\r\n\"Users\" {\"123\" {\"PersonaName\" \"Lá \\\"A\\\"\"\r\n\"MostRecent\" \"0\" // keep\r\n} \"456\" {\"MostRecent\" \"0\"}}";
        let edited = set(original, &["users", "123", "MostRecent"], "1").unwrap();
        assert_eq!(
            edited,
            original.replacen("\"MostRecent\" \"0\"", "\"MostRecent\" \"1\"", 1)
        );
        let parsed = parse(&edited).unwrap();
        let profile = object(&parsed, &["Users", "123"]).unwrap();
        assert_eq!(text(profile, "PersonaName"), Some("Lá \"A\""));
    }

    #[test]
    fn inserts_missing_registry_sections_and_rejects_invalid_input() {
        let path = [
            "Registry",
            "HKCU",
            "Software",
            "Valve",
            "Steam",
            "AutoLoginUser",
        ];
        let content = set("", &path, "next").unwrap();
        let fields = parse(&content).unwrap();
        let parent = object(&fields, &path[..path.len() - 1]).unwrap();
        assert_eq!(text(parent, "AutoLoginUser"), Some("next"));
        assert!(set("\"Registry\" {", &path, "next").is_err());
    }
}
