use serde::{Deserialize, Serialize};

/// The rows of a CSV or TSV file, the first one its header.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Table {
    pub rows: Vec<Vec<String>>,
    /// Each column's longest cell in characters, up to [`MAX_CELL`].
    #[serde(skip)]
    pub widths: Vec<usize>,
    pub cut: bool,
}

const MAX_ROWS: usize = 5000;
const MAX_COLUMNS: usize = 64;
/// Characters shown of one cell.
pub const MAX_CELL: usize = 48;

impl Table {
    /// `None` when it holds no more than one column, which reads better as text.
    pub(crate) fn read(text: &str, cut: bool) -> Option<Self> {
        let first = text.lines().next()?;
        let count = |c: char| first.matches(c).count();
        let delimiter = [',', ';', '\t', '|'].into_iter().max_by_key(|c| count(*c)).filter(|c| count(*c) > 0)?;
        let mut reader = csv::ReaderBuilder::new()
            .has_headers(false)
            .flexible(true)
            .delimiter(delimiter as u8)
            .from_reader(text.as_bytes());
        let mut table = Table { cut, ..Table::default() };
        for record in reader.records() {
            // The read stops inside the last record of a cut file.
            let Ok(record) = record else { break };
            if table.rows.len() == MAX_ROWS {
                table.cut = true;
                break;
            }
            let row: Vec<String> =
                record.iter().take(MAX_COLUMNS).map(|cell| cell.replace(['\n', '\r'], " ").trim().to_owned()).collect();
            table.rows.push(row);
        }
        table.checked()
    }

    /// Measured, and `None` for more or fewer cells than a table is shown with.
    pub(crate) fn checked(mut self) -> Option<Self> {
        self.widths.clear();
        for row in &self.rows {
            self.widths.resize(self.widths.len().max(row.len()), 1);
            for (width, cell) in self.widths.iter_mut().zip(row) {
                *width = (*width).max(cell.chars().take(MAX_CELL).count());
            }
        }
        ((2..=MAX_COLUMNS).contains(&self.widths.len()) && self.rows.len() <= MAX_ROWS).then_some(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_delimiter_is_found_and_quotes_hold() {
        let t = Table::read("name;note\nAda;\"one; two\nthree\"\nBob\n", false).unwrap();
        assert_eq!(t.rows, [vec!["name", "note"], vec!["Ada", "one; two three"], vec!["Bob"]]);
        assert_eq!(t.widths, [4, 14]);
        assert!(Table::read("just a line\nanother", false).is_none());
        assert!(Table::read("", false).is_none());
    }
}
