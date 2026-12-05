//! CSV and TSV files shown as a table in the inspector.

/// The delimiter of a file with extension `ext`, if it is a table.
pub fn delimiter(ext: &str) -> Option<char> {
    match ext {
        "csv" => Some(','),
        "tsv" | "tab" => Some('\t'),
        _ => None,
    }
}

/// A table: its first row is the header. `cols` is the most fields a row
/// has; a shorter row is taken as ending in empty fields (not filled: one
/// very long row would fill every row).
pub struct Table {
    pub rows: Vec<Vec<String>>,
    pub cols: usize,
}

impl Table {
    /// Reads `text` (without carriage returns). A field in double quotes may
    /// hold the delimiter, line breaks, and `""` for a quote.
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
        Self { rows, cols }
    }
}

/// The text of a field as drawn: its line breaks kept, a tab as four spaces.
pub fn cell_text(field: &str) -> String {
    field.replace('\t', "    ")
}

/// The name of the column at `index` as in a spreadsheet: A to Z, then AA,
/// AB and on.
pub fn column_name(index: usize) -> String {
    let mut n = index + 1;
    let mut name = Vec::new();
    while n > 0 {
        n -= 1;
        name.push(b'A' + (n % 26) as u8);
        n /= 26;
    }
    name.iter().rev().map(|&b| b as char).collect()
}

/// A field drawn aligned to the right: a number.
pub fn is_number(field: &str) -> bool {
    let t = field.trim();
    !t.is_empty() && t.replace(',', "").parse::<f64>().is_ok()
}

#[cfg(test)]
mod tests {
    use super::{column_name, is_number, Table};

    #[test]
    fn quoted_fields_hold_delimiters_quotes_and_line_breaks() {
        let t = Table::parse("a,b,c\n1,\"x, y\",\"say \"\"hi\"\"\"\n2,\"two\nlines\",\n", ',');
        assert_eq!(t.cols, 3);
        assert_eq!(t.rows.len(), 3, "the last line break does not make a row");
        assert_eq!(t.rows[1], ["1", "x, y", "say \"hi\""]);
        assert_eq!(t.rows[2], ["2", "two\nlines", ""]);
    }

    #[test]
    fn short_rows_are_left_short_and_tabs_split_tsv() {
        let t = Table::parse("a\tb\tc\n1\n", '\t');
        assert_eq!(t.cols, 3);
        assert_eq!(t.rows[1], ["1"]);
        let t = Table::parse("a,b", ',');
        assert_eq!(t.rows, [["a", "b"]], "no line break at the end");
        assert_eq!(Table::parse("", ',').rows.len(), 0);
        assert_eq!(Table::parse("a,\n", ',').rows, [["a", ""]], "an empty last field");
    }

    #[test]
    fn one_very_long_row_does_not_fill_the_others() {
        let mut text = "a,b\n".repeat(1000);
        text.push_str(&",".repeat(99_999));
        let t = Table::parse(&text, ',');
        assert_eq!(t.cols, 100_000);
        assert_eq!(t.rows.len(), 1001);
        assert!(t.rows[..1000].iter().all(|r| r.len() == 2));
    }

    #[test]
    fn numbers_are_recognized() {
        assert!(is_number("12"));
        assert!(is_number(" -3.5 "));
        assert!(is_number("1,234"));
        assert!(!is_number(""));
        assert!(!is_number("abc"));
    }

    #[test]
    fn columns_are_named_as_in_a_spreadsheet() {
        let names: Vec<String> = [0, 1, 25, 26, 27, 51, 52, 701, 702].into_iter().map(column_name).collect();
        assert_eq!(names, ["A", "B", "Z", "AA", "AB", "AZ", "BA", "ZZ", "AAA"]);
    }
}
