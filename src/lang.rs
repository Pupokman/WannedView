use std::{collections::HashMap, sync::LazyLock};
type Labels = HashMap<&'static str, HashMap<usize, &'static str>>;
static TABLE: LazyLock<Labels> = LazyLock::new(|| {
    let mut langs = Labels::new();
    for line in include_str!("labels.tsv").lines() {
        let mut row = line.splitn(3, '\t');
        let code = row.next().unwrap();
        let id = row.next().unwrap().parse().unwrap();
        langs
            .entry(code)
            .or_default()
            .insert(id, row.next().unwrap());
    }
    langs
});
pub fn label(code: &str, id: usize) -> Option<&'static str> {
    match code {
        "ru" | "" => None,
        "en" => wannedview::COMMANDS.iter().find(|e| e.1 == id).map(|e| e.0),
        _ => TABLE.get(code)?.get(&id).copied(),
    }
}
