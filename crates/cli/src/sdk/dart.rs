use std::collections::HashSet;
use std::fmt::Write;

use super::{Column, Kind, Table, lines_of, one_line};

/// Words that can't be a name in Dart, and types that a name would hide inside of its class.
const WORDS: [&str; 41] = [
    "assert", "await", "bool", "break", "case", "catch", "class", "const", "continue", "default", "do", "double",
    "dynamic", "else", "enum", "extends", "false", "final", "finally", "for", "if", "in", "int", "is", "new", "null",
    "num", "rethrow", "return", "super", "switch", "this", "throw", "true", "try", "var", "void", "while", "with",
    "yield", "late",
];
/// What every object has.
const OBJECT: [&str; 4] = ["hashCode", "runtimeType", "toString", "noSuchMethod"];
/// What the values of an enum have, because they are texts.
const STRING: [&str; 28] = [
    "value",
    "codeUnitAt",
    "codeUnits",
    "compareTo",
    "contains",
    "endsWith",
    "indexOf",
    "isEmpty",
    "isNotEmpty",
    "lastIndexOf",
    "length",
    "allMatches",
    "matchAsPrefix",
    "padLeft",
    "padRight",
    "replaceAll",
    "replaceAllMapped",
    "replaceFirst",
    "replaceFirstMapped",
    "replaceRange",
    "runes",
    "split",
    "splitMapJoin",
    "startsWith",
    "substring",
    "toLowerCase",
    "toUpperCase",
    "trim",
];
/// Classes of Dart, Flutter and the SDK that a table or an enum could be called like.
pub(super) const CLASSES: &[&str] = &[
    "DataRow",
    "TableRow",
    "DbTable",
    "DbColumn",
    "String",
    "DateTime",
    "List",
    "Map",
    "MapEntry",
    "Object",
    "Function",
    "Type",
    "Text",
    "Color",
    "Icon",
    "Image",
    "State",
    "Size",
    "Page",
    "Form",
    "Table",
    "Row",
    "Column",
    "Key",
    "Action",
    "NewRow",
    "Filter",
    "Change",
    "Query",
    "Rows",
    "Returning",
    "StacShip",
    "StacShipError",
    "SessionStore",
    "Auth",
    "User",
    "Users",
    "People",
    "SignInProvider",
    "CodeSent",
    "SessionsEnded",
    "DeletedUser",
    "Bucket",
    "Files",
    "StoredFile",
    "DeletedFile",
    "Agents",
    "Run",
    "Runs",
    "RunDetails",
    "RunStatus",
    "RunStep",
    "RunEvent",
    "RunEvents",
    "Approval",
    "JobQueue",
    "Job",
    "Jobs",
    "JobDetails",
    "JobStatus",
    "JobStarter",
    "JobAttempt",
    "JobToDo",
    "ErrorCode",
    "LiveRun",
    "LiveJob",
];

/// For each table a class with its columns and one for its rows. A value that a later deploy adds to an enum still
/// arrives, because apps on phones stay old for a long time. So enums are texts with names.
pub fn write(tables: &[Table]) -> String {
    let mut text = String::from("import 'table.dart';\n");
    let mut taken = Names::new(CLASSES);
    let classes: Vec<_> = tables
        .iter()
        .map(|table| {
            let name = pascal(&table.name);
            (taken.add(format!("{name}Table")), taken.add(format!("{name}Row")))
        })
        .collect();

    let mut enums: Vec<(&str, &[String], String)> = Vec::new();
    for choices in tables
        .iter()
        .flat_map(|table| &table.columns)
        .filter_map(|column| column.choices.as_ref())
    {
        let is_known = enums
            .iter()
            .any(|(name, values, _)| *name == choices.name && *values == choices.values);
        if !is_known {
            enums.push((&choices.name, &choices.values, taken.add(pascal(&choices.name))));
        }
    }
    for (name, values, class) in &enums {
        add_enum(&mut text, name, values, class);
    }
    for (table, (class, row)) in tables.iter().zip(&classes) {
        let columns: Vec<_> = table.columns.iter().map(|column| Typed::new(column, &enums)).collect();
        add_table(&mut text, table, &columns, class, row);
        add_row(&mut text, table, &columns, row);
    }

    text
}

/// A column with its type in Dart, without the `?`.
struct Typed<'a> {
    column: &'a Column,
    one: String,
}

impl<'a> Typed<'a> {
    fn new(column: &'a Column, enums: &[(&str, &[String], String)]) -> Self {
        let one = match (column.kind, &column.choices) {
            (Kind::Boolean, _) => "bool",
            (Kind::Integer | Kind::Bigint, _) => "int",
            (Kind::Numeric, _) => "num",
            (Kind::Float, _) => "double",
            (Kind::Timestamptz, _) => "DateTime",
            (Kind::Json, _) => "Object",
            (Kind::Enum, Some(choices)) => enums
                .iter()
                .find(|(name, values, _)| *name == choices.name && *values == choices.values)
                .map_or("String", |(.., class)| class),
            (Kind::Text | Kind::Enum, _) => "String",
        };

        Self {
            column,
            one: one.into(),
        }
    }

    fn whole(&self) -> String {
        match (self.column.list, self.column.kind) {
            // `null` is also something that JSON can be...
            (true, Kind::Json) => "List<Object?>".into(),
            (true, _) => format!("List<{}>", self.one),
            (false, _) => self.one.clone(),
        }
    }

    fn field(&self) -> String {
        let may_be_null = self.column.nullable || (self.column.kind == Kind::Json && !self.column.list);

        format!("{}{}", self.whole(), if may_be_null { "?" } else { "" })
    }

    /// What reads it from the JSON of a row.
    fn read(&self) -> String {
        let from = format!("json[{}]", quoted(&self.column.name));
        let one = |from: &str| match self.column.kind {
            Kind::Float => format!("({from} as num).toDouble()"),
            Kind::Timestamptz => format!("DateTime.parse({from} as String)"),
            Kind::Json => from.to_owned(),
            _ => format!("{from} as {}", self.one),
        };
        let is_plain = !matches!(self.column.kind, Kind::Float | Kind::Timestamptz);
        let all = if self.column.list {
            format!("[for (final _item in {from} as List) {}]", one("_item"))
        } else {
            one(&from)
        };

        match (self.column.nullable, self.column.list, is_plain) {
            (false, ..) => all,
            (true, false, true) if self.column.kind == Kind::Json => all,
            (true, false, true) => format!("{all}?"),
            _ => format!("{from} == null ? null : {all}"),
        }
    }

    /// What writes it into the JSON of a new row.
    fn write(&self, name: &str) -> String {
        match (self.column.kind, self.column.list) {
            (Kind::Timestamptz, false) => format!("{name}.toUtc().toIso8601String()"),
            (Kind::Timestamptz, true) => format!("[for (final _item in {name}) _item.toUtc().toIso8601String()]"),
            _ => name.into(),
        }
    }
}

fn add_enum(text: &mut String, name: &str, values: &[String], class: &str) {
    let mut taken = Names::new(&[&WORDS[..], &OBJECT, &STRING].concat());
    let _ = writeln!(
        text,
        "\n/// A value of `{}`. It can be one that isn't listed here, when a later deploy added it.\n\
         extension type const {class}(String value) implements String {{",
        one_line(name)
    );
    for value in values {
        let name = taken.add(camel(value, "empty"));
        let _ = writeln!(text, "  static const {name} = {class}({});", quoted(value));
    }
    let known: Vec<_> = values
        .iter()
        .map(|value| format!("{class}({})", quoted(value)))
        .collect();
    let _ = writeln!(
        text,
        "\n  static const List<{class}> {} = [{}];\n}}",
        taken.add("values".into()),
        known.join(", ")
    );
}

fn add_table(text: &mut String, table: &Table, columns: &[Typed], class: &str, row: &str) {
    text.push('\n');
    about(
        text,
        "",
        &format!("The columns of `{}`.", one_line(&table.name)),
        &lines_of(table.comment.as_deref()),
    );
    let key: Vec<_> = table.primary_key.iter().map(|name| quoted(name)).collect();
    let _ = writeln!(
        text,
        "abstract final class {class} {{\n  static const rows = DbTable<{row}>({}, {row}.fromJson, key: [{}]);\n",
        quoted(&table.name),
        key.join(", ")
    );
    let mut taken = Names::new(&[&WORDS[..], &OBJECT, &["rows", "row"]].concat());
    for (number, column) in columns.iter().enumerate() {
        let name = taken.add(camel(&column.column.name, &format!("column{}", number + 1)));
        let _ = writeln!(
            text,
            "  static const {name} = DbColumn<{row}, {}>({});",
            column.field(),
            quoted(&column.column.name)
        );
    }

    let written: Vec<_> = columns.iter().filter(|column| !column.column.read_only).collect();
    if table.writable && !written.is_empty() {
        let mut taken = Names::new(&[&WORDS[..], &OBJECT].concat());
        let (mut parameters, mut values) = (String::new(), String::new());
        for (number, column) in written.iter().enumerate() {
            let name = taken.add(camel(&column.column.name, &format!("column{}", number + 1)));
            let key = quoted(&column.column.name);
            let value = column.write(&name);
            if column.column.is_required() {
                let _ = writeln!(parameters, "    required {} {name},", column.field());
                let _ = writeln!(values, "    {key}: {value},");
            } else {
                let _ = writeln!(parameters, "    {}? {name},", column.whole());
                let _ = writeln!(values, "    if ({name} != null) {key}: {value},");
            }
        }
        let _ = writeln!(
            text,
            "\n  /// A new row. What is left out gets its default, or stays empty.\n  \
             static NewRow<{row}> row({{\n{parameters}  }}) => NewRow({{\n{values}  }});"
        );
    }
    text.push_str("}\n");
}

fn add_row(text: &mut String, table: &Table, columns: &[Typed], row: &str) {
    let mut taken = Names::new(&[&WORDS[..], &OBJECT, &["fromJson"]].concat());
    let (mut parameters, mut values, mut fields) = (String::new(), String::new(), String::new());
    for (number, column) in columns.iter().enumerate() {
        let name = taken.add(camel(&column.column.name, &format!("column{}", number + 1)));
        let _ = writeln!(parameters, "    required this.{name},");
        let _ = writeln!(values, "    {name}: {},", column.read());
        if let [first, rest @ ..] = &column.column.about()[..] {
            fields.push('\n');
            about(&mut fields, "  ", first, rest);
        }
        let _ = writeln!(fields, "  final {} {name};", column.field());
    }
    let _ = writeln!(
        text,
        "\n/// A row of `{}`.\nfinal class {row} {{\n  const {row}({{\n{parameters}  }});\n\n  \
         factory {row}.fromJson(Map<String, dynamic> json) => {row}(\n{values}  );\n\n{}}}",
        one_line(&table.name),
        fields.trim_start_matches('\n')
    );
}

fn about(text: &mut String, indent: &str, first: &str, rest: &[String]) {
    let _ = writeln!(text, "{indent}/// {first}");
    for line in rest {
        let _ = writeln!(text, "{indent}/// {line}");
    }
}

/// Names of one place, each of them once.
struct Names(HashSet<String>);

impl Names {
    fn new(taken: &[&str]) -> Self {
        Self(taken.iter().map(ToString::to_string).collect())
    }

    fn add(&mut self, mut name: String) -> String {
        while !self.0.insert(name.clone()) {
            name.push('_');
        }

        name
    }
}

/// The parts of a name: `due-date`, `due_date` and `dueDate` have two.
fn words(name: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut before = ' ';
    for char in name.chars() {
        let starts = !char.is_ascii_alphanumeric() || (char.is_ascii_uppercase() && before.is_ascii_lowercase());
        if starts {
            words.push(String::new());
        }
        if let (true, Some(word)) = (char.is_ascii_alphanumeric(), words.last_mut()) {
            word.push(char.to_ascii_lowercase());
        }
        before = char;
    }
    words.retain(|word| !word.is_empty());

    words
}

fn pascal(name: &str) -> String {
    let name: String = words(name)
        .iter()
        .map(|word| word[..1].to_ascii_uppercase() + &word[1..])
        .collect();

    if name.starts_with(|char: char| char.is_ascii_uppercase()) {
        name
    } else {
        format!("X{name}")
    }
}

fn camel(name: &str, otherwise: &str) -> String {
    let words = words(name);
    let Some((first, rest)) = words.split_first() else {
        return otherwise.into();
    };
    let start = if first.starts_with(|char: char| char.is_ascii_digit()) {
        "x"
    } else {
        ""
    };
    let rest = if rest.is_empty() {
        String::new()
    } else {
        pascal_words(rest)
    };

    format!("{start}{first}{rest}")
}

fn pascal_words(words: &[String]) -> String {
    words
        .iter()
        .map(|word| word[..1].to_ascii_uppercase() + &word[1..])
        .collect()
}

fn quoted(text: &str) -> String {
    let mut quoted = String::from("'");
    for char in text.chars() {
        match char {
            '\'' | '\\' | '$' => quoted.extend(['\\', char]),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            _ => quoted.push(char),
        }
    }
    quoted.push('\'');

    quoted
}
