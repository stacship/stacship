use std::fmt::Write;

use serde_json::json;

use super::{Column, Kind, Table, lines_of};

const JSON: &str = "/** What a `json` or `jsonb` column can hold. */
export type Json = string | number | boolean | null | Json[] | { [key: string]: Json | undefined };
";

/// One type with all tables: what a row has, what a new one needs, and what can be changed.
pub fn write(tables: &[Table]) -> String {
    let mut text = String::from(JSON);
    text.push_str("\n/** The project's tables and views. */\nexport type Tables = {\n");
    for table in tables {
        about(&mut text, 2, &lines_of(table.comment.as_deref()));
        let _ = writeln!(text, "  {}: {{", name(&table.name));
        text.push_str("    Row: {\n");
        for column in &table.columns {
            let mut lines = column.about();
            if column.kind == Kind::Bigint {
                lines.push("JavaScript rounds numbers above 9007199254740991.".into());
            }
            about(&mut text, 6, &lines);
            let _ = writeln!(text, "      {}: {};", name(&column.name), value(column));
        }
        text.push_str("    };\n");

        let written: Vec<_> = table.columns.iter().filter(|column| !column.read_only).collect();
        for (kind, is_insert) in [("Insert", true), ("Update", false)] {
            if !table.writable {
                let _ = writeln!(text, "    {kind}: never;");
                continue;
            }
            let _ = writeln!(text, "    {kind}: {{");
            for column in &written {
                let mark = if is_insert && column.is_required() { "" } else { "?" };
                let _ = writeln!(text, "      {}{mark}: {};", name(&column.name), value(column));
            }
            text.push_str("    };\n");
        }
        text.push_str("  };\n");
    }
    text.push_str("};\n");

    text
}

fn value(column: &Column) -> String {
    let choices = column.choices.as_ref().map(|choices| &choices.values);
    let one = match column.kind {
        Kind::Text | Kind::Timestamptz => "string".into(),
        Kind::Boolean => "boolean".into(),
        Kind::Integer | Kind::Bigint | Kind::Numeric | Kind::Float => "number".into(),
        Kind::Json => "Json".into(),
        Kind::Enum => match choices {
            Some(values) if !values.is_empty() => {
                let values: Vec<_> = values.iter().map(|value| json!(value).to_string()).collect();
                values.join(" | ")
            }
            _ => "never".to_owned(),
        },
    };
    let all = match column.list {
        true if one.contains('|') => format!("({one})[]"),
        true => format!("{one}[]"),
        false => one,
    };

    if column.nullable { format!("{all} | null") } else { all }
}

/// A name as it is, or in quotes when it isn't one in TypeScript.
fn name(name: &str) -> String {
    let is_plain = name
        .chars()
        .all(|char| char.is_ascii_alphanumeric() || char == '_' || char == '$')
        && !name.starts_with(|char: char| char.is_ascii_digit());

    if is_plain && !name.is_empty() {
        name.into()
    } else {
        json!(name).to_string()
    }
}

fn about(text: &mut String, indent: usize, lines: &[String]) {
    let lines: Vec<_> = lines.iter().map(|line| line.replace("*/", "*\\/")).collect();
    let _ = match &lines[..] {
        [] => Ok(()),
        [line] => writeln!(text, "{:indent$}/** {line} */", ""),
        lines => {
            let lines: String = lines.iter().map(|line| format!("{:indent$} * {line}\n", "")).collect();
            writeln!(text, "{:indent$}/**\n{lines}{:indent$} */", "", "")
        }
    };
}
