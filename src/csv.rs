//! CSV and TSV files shown as a table in the inspector.

/// The delimiter of a file with extension `ext`, if it is a table.
pub fn delimiter(ext: &str) -> Option<char> {
    match ext {
        "csv" => Some(','),
        "tsv" | "tab" => Some('\t'),
        _ => None,
    }
}

/// A table: its first row is the header. Every row has `cols` fields.
pub struct Table {
    pub rows: Vec<Vec<String>>,
    pub cols: usize,
}

impl Table {
    /// Reads `text` (without carriage returns). A field in double quotes may
    /// hold the delimiter, line breaks, and `""` for a quote. Rows shorter
    /// than the longest are filled with empty fields.
    pub fn parse(text: &str, delim: char) -> Self {
        let mut rows: Vec<Vec<String>> = Vec::new();
        let mut row: Vec<String> = Vec::new();
        let mut field = String::new();
        let mut quoted = false;
        let mut started = false;
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if quoted {
                if c == '"' {
                    if chars.peek() == Some(&'"') {
                        chars.next();
                        field.push('"');
                    } else {
                        quoted = false;
                    }
                } else {
                    field.push(c);
                }
                continue;
            }
            match c {
                '"' if field.is_empty() => {
                    quoted = true;
                    started = true;
                }
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                    started = false;
                }
                c if c == delim => {
                    row.push(std::mem::take(&mut field));
                    started = true;
                }
                c => {
                    field.push(c);
                    started = true;
                }
            }
        }
        if started || !field.is_empty() || !row.is_empty() {
            row.push(field);
            rows.push(row);
        }
        let cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
        for r in &mut rows {
            r.resize(cols, String::new());
        }
        Self { rows, cols }
    }
}

/// The text of a field as drawn: its line breaks kept, a tab as four spaces.
pub fn cell_text(field: &str) -> String {
    field.replace('\t', "    ")
}

/// A field drawn aligned to the right: a number.
pub fn is_number(field: &str) -> bool {
    let t = field.trim();
    !t.is_empty() && t.replace(',', "").parse::<f64>().is_ok()
}

#[cfg(test)]
mod tests {
    use super::{is_number, Table};

    #[test]
    fn quoted_fields_hold_delimiters_quotes_and_line_breaks() {
        let t = Table::parse("a,b,c\n1,\"x, y\",\"say \"\"hi\"\"\"\n2,\"two\nlines\",\n", ',');
        assert_eq!(t.cols, 3);
        assert_eq!(t.rows.len(), 3, "the last line break does not make a row");
        assert_eq!(t.rows[1], ["1", "x, y", "say \"hi\""]);
        assert_eq!(t.rows[2], ["2", "two\nlines", ""]);
    }

    #[test]
    fn short_rows_are_filled_and_tabs_split_tsv() {
        let t = Table::parse("a\tb\tc\n1\n", '\t');
        assert_eq!(t.cols, 3);
        assert_eq!(t.rows[1], ["1", "", ""]);
        let t = Table::parse("a,b", ',');
        assert_eq!(t.rows, [["a", "b"]], "no line break at the end");
        assert_eq!(Table::parse("", ',').rows.len(), 0);
        assert_eq!(Table::parse("a,\n", ',').rows, [["a", ""]], "an empty last field");
    }

    #[test]
    fn numbers_are_recognized() {
        assert!(is_number("12"));
        assert!(is_number(" -3.5 "));
        assert!(is_number("1,234"));
        assert!(!is_number(""));
        assert!(!is_number("abc"));
    }
}
