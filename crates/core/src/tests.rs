use super::*;
use std::fs;

fn setup() -> (tempfile::TempDir, PathBuf, Index) {
    let tmp = tempfile::tempdir().unwrap();
    let docs = tmp.path().join("docs");
    fs::create_dir(&docs).unwrap();
    let index = Index::open(&tmp.path().join("db/index.db")).unwrap();
    index.add_root(&docs).unwrap();
    (tmp, docs, index)
}

fn refresh(index: &mut Index) -> IndexReport {
    index.refresh(None, &mut |_, _, _| true).unwrap()
}

fn names(index: &Index, query: &str) -> Vec<String> {
    let mut names: Vec<String> = index
        .search(query, 50)
        .unwrap()
        .iter()
        .map(|h| Path::new(&h.path).file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// A one-page PDF with a single line of text.
fn tiny_pdf(text: &str) -> Vec<u8> {
    let stream = format!("BT /F1 24 Tf 72 700 Td ({text}) Tj ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_owned(),
        format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend(format!("{} 0 obj\n{object}\nendobj\n", i + 1).bytes());
    }
    let xref = pdf.len();
    pdf.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
    for offset in offsets {
        pdf.extend(format!("{offset:010} 00000 n \n").bytes());
    }
    pdf.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF", objects.len() + 1).bytes());
    pdf
}

#[test]
fn finds_partial_words_across_lines_and_in_names() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("a.md"), "Invoice 42\n\ndue in March\n").unwrap();
    fs::write(docs.join("april.txt"), "invoice for the fourth month\n").unwrap();
    refresh(&mut index);

    assert_eq!(names(&index, "invoi march"), ["a.md"]);
    assert_eq!(names(&index, "INVOICE"), ["a.md", "april.txt"]);
    assert_eq!(names(&index, "april"), ["april.txt"]);
    assert_eq!(index.search("march", 5).unwrap()[0].snippet, "due in March");
    assert_eq!(names(&index, "").len(), 2);
}

#[test]
fn short_words_and_punctuation_are_literal() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("a.txt"), "c++ is not \"go\"\n").unwrap();
    refresh(&mut index);
    for query in ["c++", "go", "NOT", "\"go", "is c++"] {
        assert_eq!(names(&index, query), ["a.txt"], "query {query}");
    }
    assert!(names(&index, "zz").is_empty());
}

#[test]
fn follows_edits_deletions_and_removed_folders() {
    let (_tmp, docs, mut index) = setup();
    let file = docs.join("a.txt");
    fs::write(&file, "apple").unwrap();
    assert_eq!(refresh(&mut index).added, 1);
    assert_eq!(refresh(&mut index).unchanged, 1);

    fs::write(&file, "banana split").unwrap();
    assert_eq!(refresh(&mut index).updated, 1);
    assert!(names(&index, "apple").is_empty());
    assert_eq!(names(&index, "banana"), ["a.txt"]);

    fs::remove_file(&file).unwrap();
    assert_eq!(refresh(&mut index).removed, 1);

    fs::write(&file, "cherry").unwrap();
    refresh(&mut index);
    let root = index.roots().unwrap()[0].clone();
    index.remove_root(&root).unwrap();
    assert_eq!(index.count().unwrap(), 0);
    assert!(file.exists());
}

#[test]
fn skips_hidden_and_keeps_index_when_folder_vanishes() {
    let (_tmp, docs, mut index) = setup();
    fs::create_dir(docs.join(".secret")).unwrap();
    fs::write(docs.join(".secret/key.txt"), "password").unwrap();
    fs::write(docs.join("a.txt"), "password policy").unwrap();
    refresh(&mut index);
    assert_eq!(names(&index, "password"), ["a.txt"]);

    fs::remove_dir_all(&docs).unwrap();
    assert_eq!(refresh(&mut index).removed, 0);
    assert_eq!(names(&index, "password"), ["a.txt"]);
}

#[test]
fn retries_a_failed_file_on_request() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("broken.pdf"), "not a pdf").unwrap();
    assert_eq!(refresh(&mut index).failed, 1);
    assert_eq!(index.failed_count().unwrap(), 1);
    assert_eq!(refresh(&mut index).unchanged, 1);
    index.retry_failed().unwrap();
    assert_eq!(refresh(&mut index).failed, 1);
    assert_eq!(index.count().unwrap(), 1);
}

#[test]
fn reads_pdf_text_and_marks_the_match() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("r.pdf"), tiny_pdf("Quarterly budget report")).unwrap();
    assert_eq!(refresh(&mut index).added, 1);

    let hit = &index.search("budg", 5).unwrap()[0];
    assert_eq!(hit.kind, "pdf");
    assert!(hit.thumb.is_some());
    let file = index.file(hit.id).unwrap();
    let marks = marks(&file.pages[0], &words("budg"));
    assert_eq!(marks.len(), 1);
    assert!(marks[0].x > 0.1 && marks[0].x < 0.6 && marks[0].y < 0.2 && marks[0].w > 0.0);
}
