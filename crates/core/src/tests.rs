use super::*;
use std::fs;

/// Whether this run is in the given time zone. If not, the named test is run again in a process that is, as the
/// zone is read from the environment and tests share theirs.
pub(crate) fn in_zone(zone: &str, test: &str) -> bool {
    if std::env::var("TZ").is_ok_and(|z| z == zone) {
        return true;
    }
    if !Path::new("/usr/share/zoneinfo").join(zone).exists() {
        return false;
    }
    let run = std::process::Command::new(std::env::current_exe().unwrap())
        .args([test, "--exact"])
        .env("TZ", zone)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&run.stdout);
    assert!(run.status.success() && said.contains("1 passed"), "in {zone}: {said}");
    false
}

fn setup() -> (tempfile::TempDir, PathBuf, Index) {
    let tmp = tempfile::tempdir().unwrap();
    let docs = tmp.path().join("docs");
    fs::create_dir(&docs).unwrap();
    let index = Index::open(&tmp.path().join("db/index.db")).unwrap();
    index.add_root(&docs).unwrap();
    (tmp, docs, index)
}

fn refresh(index: &mut Index) -> IndexReport {
    index.refresh(None, &mut |_, _, _, _| true).unwrap()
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
    let marks = marks(&file.pages[0], &["budg".to_owned()]);
    assert_eq!(marks.len(), 1);
    assert!(marks[0].x > 0.1 && marks[0].x < 0.6 && marks[0].y < 0.2 && marks[0].w > 0.0);
}

#[test]
fn filters_by_type_and_folder() {
    let (_tmp, docs, mut index) = setup();
    fs::create_dir(docs.join("Bills")).unwrap();
    fs::write(docs.join("Bills/power.txt"), "electricity 2026").unwrap();
    fs::write(docs.join("note.txt"), "electricity cut").unwrap();
    refresh(&mut index);

    assert_eq!(names(&index, "electricity in:bil"), ["power.txt"]);
    assert_eq!(names(&index, "electricity type:pdf"), Vec::<String>::new());
    assert_eq!(names(&index, "type:text date:today").len(), 2);
    assert!(names(&index, "before:2001").is_empty());
}

#[test]
fn falls_back_to_related_and_near_words() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("a.txt"), "Electricity bill for the flat").unwrap();
    fs::write(docs.join("b.txt"), "A billion reasons").unwrap();
    refresh(&mut index);

    let hits = index.search("invoice", 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].via.as_deref(), Some("bill"));

    let hits = index.search("electrcity", 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].terms, ["electricity"]);

    assert!(index.search("electricity", 10).unwrap()[0].via.is_none());
}

#[test]
fn builds_the_word_list_for_an_older_index_and_keeps_searches() {
    let (tmp, docs, mut index) = setup();
    fs::write(docs.join("a.txt"), "quarterly statement").unwrap();
    refresh(&mut index);
    index.db.execute_batch("DELETE FROM vocab; PRAGMA user_version = 0;").unwrap();
    drop(index);

    let index = Index::open(&tmp.path().join("db/index.db")).unwrap();
    assert_eq!(names(&index, "statment"), ["a.txt"]);
    index.set_saved("statement type:pdf", true).unwrap();
    index.set_saved("statement type:pdf", true).unwrap();
    assert_eq!(index.saved().unwrap(), ["statement type:pdf"]);
    index.set_saved("statement type:pdf", false).unwrap();
    assert!(index.saved().unwrap().is_empty());
}

#[test]
fn lists_folders_scopes_searches_and_excludes() {
    let (_tmp, docs, mut index) = setup();
    fs::create_dir_all(docs.join("work/2026")).unwrap();
    fs::write(docs.join("work/2026/a.txt"), "report see https://example.com mail me@example.com").unwrap();
    fs::write(docs.join("work-old.txt"), "report").unwrap();
    refresh(&mut index);

    let folders = index.folders().unwrap();
    let shape: Vec<(&str, usize, usize, bool)> =
        folders.iter().map(|f| (f.name.as_str(), f.depth, f.count, f.has_children)).collect();
    assert_eq!(shape, [("docs", 0, 2, true), ("work", 1, 1, true), ("2026", 2, 1, false)]);

    let work = folders[1].path.clone();
    let scope = Scope { folder: Some(&work), ..Scope::default() };
    assert_eq!(index.search_in("report", &scope, 10).unwrap().len(), 1);
    assert_eq!(names(&index, "has:link"), ["a.txt"]);
    assert_eq!(names(&index, "report has:email"), ["a.txt"]);
    assert_eq!(index.counts().unwrap().text, 2);

    index.set_excluded(&work, true).unwrap();
    refresh(&mut index);
    assert_eq!(names(&index, "report"), ["work-old.txt"]);
    index.set_excluded(&work, false).unwrap();
    refresh(&mut index);
    assert_eq!(names(&index, "report").len(), 2);

    index.set_setting("theme", "dark").unwrap();
    index.set_setting("theme", "light").unwrap();
    assert_eq!(index.setting("theme").unwrap().as_deref(), Some("light"));
    index.clear().unwrap();
    assert_eq!(index.counts().unwrap().all, 0);
    assert_eq!(refresh(&mut index).added, 2);
}

#[test]
fn sorts_by_name_and_age_and_narrows_by_kind() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("b.txt"), "report").unwrap();
    fs::write(docs.join("A.txt"), "report").unwrap();
    refresh(&mut index);

    let listed = |sort, kind| -> Vec<String> {
        let scope = Scope { sort, kind, ..Scope::default() };
        let hits = index.search_in("", &scope, 10).unwrap();
        hits.iter().map(|h| h.path.rsplit('/').next().unwrap().to_owned()).collect()
    };
    assert_eq!(listed(Sort::Name, None), ["A.txt", "b.txt"]);
    assert_eq!(listed(Sort::Oldest, Some("text")).len(), 2);
    assert!(listed(Sort::Newest, Some("pdf")).is_empty());
}

#[test]
fn recognises_secrets_and_leaves_ordinary_text() {
    use crate::query::contains_secret;
    assert!(contains_secret("key: sk-abcdefghijklmnopqrstuvwxyz123456"));
    assert!(contains_secret("export GITHUB=ghp_abcdefghijklmnopqrstuvwxyz0123"));
    assert!(contains_secret("aws AKIAABCDEFGHIJKLMNOP"));
    assert!(contains_secret("-----BEGIN RSA PRIVATE KEY-----"));
    assert!(contains_secret("DB_PASSWORD = hunter2hunter2"));
    assert!(contains_secret("token: \"abcd1234efgh\""));
    assert!(!contains_secret("Reset your password at the link below"));
    assert!(!contains_secret("the secret: to be kind"));
    assert!(!contains_secret("a sketch-of-things and sk-short"));
}

#[test]
fn combines_several_words() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("both.txt"), "the invoice for the kettle arrived").unwrap();
    fs::write(docs.join("one.txt"), "an invoice only").unwrap();
    fs::write(docs.join("other.txt"), "kettle repair and warranty").unwrap();
    fs::write(docs.join("far.txt"), "invoice a b c d e f g h kettle").unwrap();
    refresh(&mut index);

    let found = |input: &str, scope: &Scope| -> Vec<String> {
        let mut names: Vec<String> = index
            .search_in(input, scope, 20)
            .unwrap()
            .iter()
            .map(|h| h.path.rsplit('/').next().unwrap().to_owned())
            .collect();
        names.sort();
        names
    };
    let plain = Scope::default();
    assert_eq!(found("invoice kettle", &plain), ["both.txt", "far.txt"]);
    assert_eq!(found("invoice OR kettle", &plain).len(), 4);
    assert_eq!(found("invoice -kettle", &plain), ["one.txt"]);
    assert_eq!(found("invoice kettle near:3", &plain), ["both.txt"]);
    assert_eq!(found("\"invoice for the kettle\"", &plain), ["both.txt"]);
    assert_eq!(found("invoice kettle", &Scope { mode: Mode::Any, ..Scope::default() }).len(), 4);
    assert_eq!(found("invoice for the kettle", &Scope { mode: Mode::Phrase, ..Scope::default() }), ["both.txt"]);

    // Files with only some of the words come after those with all of them.
    let some = index.search_in("invoice kettle", &Scope { partial: true, ..Scope::default() }, 20).unwrap();
    assert_eq!(some.len(), 4);
    assert!(some[..2].iter().all(|h| h.matched == 2));
    assert!(some[2..].iter().all(|h| h.matched == 1 && h.total == 2));

    // Each result says how often every word appears, and is scored against the best.
    let hits = index.search("invoice", 20).unwrap();
    assert!(hits.iter().all(|h| h.counts.iter().any(|(w, n)| w == "invoice" && *n >= 1)));
    assert_eq!(hits.iter().filter_map(|h| h.score).max(), Some(100));
    assert!(hits.iter().all(|h| h.score.is_some_and(|s| (1..=100).contains(&s))));

    let counts = index.word_counts("invoice kettle", &plain).unwrap();
    assert_eq!(counts.iter().map(|c| (c.word.as_str(), c.files)).collect::<Vec<_>>(), [("invoice", 3), ("kettle", 3)]);
}

#[test]
fn filters_by_size_pages_and_qr() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("small.txt"), "note tiny").unwrap();
    fs::write(docs.join("big.txt"), format!("note {}", "x".repeat(3000))).unwrap();
    fs::write(docs.join("code.txt"), "note\nQR code: https://example.com/q").unwrap();
    refresh(&mut index);
    assert_eq!(names(&index, "note size:>2kb"), ["big.txt"]);
    assert_eq!(names(&index, "note size:<1kb").len(), 2);
    assert_eq!(names(&index, "note has:qr"), ["code.txt"]);
    // Text files have no pages, so a page limit leaves them out.
    assert!(names(&index, "note pages:>0").is_empty());
    assert_eq!(names(&index, "note pages:<1").len(), 3);
    // An unfinished filter is ignored.
    assert_eq!(names(&index, "note size:>").len(), 3);
}

#[test]
fn leaves_out_code_files_and_project_folders_until_asked() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("notes.md"), "tracker notes").unwrap();
    fs::write(docs.join("response.json"), "{\"tracker\": 1}").unwrap();
    fs::create_dir_all(docs.join("app")).unwrap();
    fs::write(docs.join("app/package.json"), "{}").unwrap();
    fs::write(docs.join("app/README.md"), "tracker readme").unwrap();
    let report = refresh(&mut index);
    assert_eq!(names(&index, "tracker"), ["notes.md"]);
    assert_eq!((report.skipped_code, report.skipped_projects), (1, 1));

    index.set_setting("include_code", "true").unwrap();
    refresh(&mut index);
    assert_eq!(names(&index, "tracker").len(), 3);

    // Turning it off again forgets them, and leaves the files where they are.
    index.set_setting("include_code", "false").unwrap();
    refresh(&mut index);
    assert_eq!(names(&index, "tracker"), ["notes.md"]);
    assert!(docs.join("response.json").exists());
}

#[test]
fn identical_files_share_their_text_and_hashes_fill_in_later() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("a.txt"), "plain").unwrap();
    refresh(&mut index);
    // Text files are not hashed; pictures and PDFs are, so only the backfill has nothing to do here.
    assert_eq!(index.backfill_hashes(10).unwrap(), 0);
}

fn stand_in_model() -> Arc<Meaning> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/meaning");
    Arc::new(Meaning::load(&dir).unwrap())
}

/// Reads every waiting word, a few at a time as the app does.
fn embed_all(index: &Index) {
    while index.embed_pending(3).unwrap() > 0 {}
}

#[test]
fn the_model_places_words_of_one_topic_close_together() {
    use meaning::Embedder;
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/meaning");
    let model = meaning::Onnx::load(&dir).unwrap();
    let words: Vec<String> = ["kettle", "teapot", "invoice", "Kettle"].map(String::from).to_vec();
    let v = model.embed(&words).unwrap();
    let cos = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
    assert!(cos(&v[0], &v[1]) > 0.8, "kettle and teapot should be close");
    assert!(cos(&v[0], &v[2]) < 0.3, "kettle and invoice should be far apart");
    assert!(cos(&v[0], &v[3]) > 0.99, "case does not change the meaning");
    // One at a time or in a group gives the same vector.
    let alone = model.embed(&words[1..2]).unwrap();
    assert!(cos(&v[1], &alone[0]) > 0.99);
}

#[test]
fn finds_files_by_meaning_and_each_word_still_has_to_match() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("shelf.txt"), "a teapot on the shelf, and the receipt\n").unwrap();
    fs::write(docs.join("money.txt"), "invoice due on friday\n").unwrap();
    fs::write(docs.join("fruit.txt"), "banana bread recipe\n").unwrap();
    refresh(&mut index);

    // Without the model only the spelling counts.
    assert!(names(&index, "kettle").is_empty());

    index.set_meaning(Some(stand_in_model()));
    assert_eq!(index.meaning_progress().unwrap().0, 0);
    embed_all(&index);
    assert_eq!(index.meaning_progress().unwrap().1, 0);

    let hits = index.search("kettle", 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].path.ends_with("shelf.txt"));
    assert!(hits[0].sense, "the result says it was found by meaning");
    assert_eq!(hits[0].via.as_deref(), Some("teapot"));

    // Every typed word must match, by its spelling or by its meaning.
    assert_eq!(names(&index, "kettle bill"), ["shelf.txt"]);
    assert_eq!(names(&index, "kettle passport"), Vec::<String>::new());
    // A word that is really there still matches by itself, and nothing else is pulled in.
    assert_eq!(names(&index, "banana"), ["fruit.txt"]);
    assert_eq!(names(&index, "bill"), ["money.txt", "shelf.txt"]);
}

#[test]
fn meaning_vectors_are_rebuilt_when_the_model_changes() {
    struct Fake(&'static str);
    impl meaning::Embedder for Fake {
        fn id(&self) -> String {
            self.0.to_owned()
        }
        fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
            Ok(texts.iter().map(|_| vec![1.0, 0.0]).collect())
        }
    }
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("a.txt"), "teapot kettle\n").unwrap();
    refresh(&mut index);
    index.set_meaning(Some(Arc::new(Meaning::new(Box::new(Fake("one"))))));
    embed_all(&index);
    assert_eq!(index.meaning_progress().unwrap(), (2, 0));
    // New words are picked up without redoing the old ones.
    fs::write(docs.join("b.txt"), "saucepan\n").unwrap();
    refresh(&mut index);
    assert_eq!(index.meaning_progress().unwrap(), (2, 1));
    embed_all(&index);
    assert_eq!(index.meaning_progress().unwrap(), (3, 0));
    // Another model starts the list again.
    index.set_meaning(Some(Arc::new(Meaning::new(Box::new(Fake("two"))))));
    assert_eq!(index.embed_pending(1).unwrap(), 2);
}

#[test]
fn picks_links_emails_amounts_dates_and_references_out_of_text() {
    let text = "Order #AB-123456 placed 14 Mar 2026.\nTotal ₹1,299.50 (was $15.00). Pay at https://shop.example.com/pay?id=7.\n\
                Mail help@shop.example.com. Tracking: 1Z999AA10123456784, due 2026-03-20 and 03/04/2026.\n\
                Order status: shipped. Again help@shop.example.com";
    let found = info::find(text);
    let of = |kind: &str| -> Vec<&str> { found.iter().filter(|f| f.kind == kind).map(|f| f.value.as_str()).collect() };
    assert_eq!(of("link"), ["https://shop.example.com/pay?id=7"]);
    assert_eq!(of("email"), ["help@shop.example.com"]);
    assert_eq!(of("amount"), ["₹1,299.50", "$15.00"]);
    assert_eq!(of("date"), ["14 Mar 2026", "2026-03-20", "03/04/2026"]);
    assert_eq!(of("reference"), ["AB-123456", "1Z999AA10123456784"]);
    assert!(info::find("nothing to see here").is_empty());
}

/// A zip file holding the given parts, built the way word processors do.
fn zip_of(parts: &[(&str, &str)]) -> Vec<u8> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, text) in parts {
        zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn reads_word_excel_powerpoint_opendocument_and_epub_files() {
    let (_tmp, docs, mut index) = setup();
    let docx = zip_of(&[(
        "word/document.xml",
        r#"<w:document><w:body><w:p><w:r><w:t xml:space="preserve">Quarterly </w:t></w:r><w:r><w:t>budget &amp; plan</w:t></w:r></w:p>
           <w:p><w:r><w:instrText>HYPERLINK "secretfield"</w:instrText></w:r><w:r><w:t>second paragraph</w:t></w:r></w:p></w:body></w:document>"#,
    )]);
    let xlsx = zip_of(&[
        ("xl/sharedStrings.xml", "<sst><si><t>Teapot inventory</t></si><si><t>Shelf</t></si></sst>"),
        ("xl/worksheets/sheet1.xml", r#"<row><c t="inlineStr"><is><t>Alpha</t></is></c><c><v>7</v></c><c t="inlineStr"><is><t>Beta</t></is></c></row>"#),
    ]);
    let pptx = zip_of(&[
        ("ppt/slides/slide10.xml", "<p:sld><a:p><a:r><a:t>Tenth slide</a:t></a:r></a:p></p:sld>"),
        ("ppt/slides/slide2.xml", "<p:sld><a:p><a:r><a:t>Second slide</a:t></a:r></a:p></p:sld>"),
    ]);
    let odt = zip_of(&[("content.xml", "<office:text><text:p>Hello <text:span>from</text:span> writer</text:p><text:p>Dos&#233;</text:p></office:text>")]);
    let epub = zip_of(&[("OEBPS/ch1.xhtml", "<html><head><style>p{color:red}</style></head><body><h1>Chapter</h1><p>Moby voyage</p></body></html>")]);
    for (name, bytes) in [("plan.docx", &docx), ("stock.xlsx", &xlsx), ("deck.pptx", &pptx), ("note.odt", &odt), ("book.epub", &epub)] {
        fs::write(docs.join(name), bytes).unwrap();
    }
    fs::write(docs.join("broken.docx"), b"not a zip").unwrap();
    let report = refresh(&mut index);
    assert_eq!((report.added, report.failed), (5, 1));

    assert_eq!(names(&index, "quarterly budget"), ["plan.docx"]);
    assert_eq!(names(&index, "budget & plan"), ["plan.docx"]);
    assert_eq!(names(&index, "secretfield"), Vec::<String>::new(), "field codes are not text");
    assert_eq!(names(&index, "teapot shelf"), ["stock.xlsx"]);
    assert_eq!(names(&index, "slide"), ["deck.pptx"]);
    assert_eq!(names(&index, "writer"), ["note.odt"]);
    assert_eq!(names(&index, "dosé"), ["note.odt"]);
    assert_eq!(names(&index, "voyage"), ["book.epub"]);
    assert_eq!(names(&index, "color"), Vec::<String>::new(), "style rules are not text");

    // Neighbouring cells stay apart.
    let sheet = index.search("alpha", 5).unwrap();
    assert!(index.file(sheet[0].id).unwrap().body.contains("Alpha 7 Beta"));

    // Slides come in order, and the text is what the preview shows.
    let hit = index.search("slide", 5).unwrap();
    let body = index.file(hit[0].id).unwrap().body;
    assert!(body.find("Second").unwrap() < body.find("Tenth").unwrap());
}

#[test]
fn reads_the_numbers_in_excel_cells_next_to_their_words() {
    let (_tmp, docs, mut index) = setup();
    let xlsx = zip_of(&[
        ("xl/sharedStrings.xml", "<sst><si><t>Widget</t></si><si><r><t>Gad</t></r><r><t>get</t></r></si><si><t>Unused</t></si></sst>"),
        (
            "xl/worksheets/sheet1.xml",
            r#"<worksheet><sheetData><row r="1"><c r="A1" t="s" s="17"><v>0</v></c><c r="B1" s="4"><v>48250</v></c><c r="C1"><v>0.10000000000000001</v></c></row>
               <row r="2"><c r="A2" t="s"><v>1</v></c><c r="B2"><f>SUM(B1:B1)</f><v>96500</v></c><c r="C2" t="str"><f>CONCAT("x")</f><v>overdue</v></c></row>
               <row r="3"><c r="A3" t="inlineStr"><is><t>Sprocket</t></is></c><c r="B3" t="b"><v>1</v></c><c r="C3" t="e"><v>#DIV/0!</v></c><c r="D3" s="9"/><c r="E3"><v>1.2500000000000001E3</v></c></row></sheetData></worksheet>"#,
        ),
    ]);
    fs::write(docs.join("stock.xlsx"), xlsx).unwrap();
    assert_eq!(refresh(&mut index).added, 1);
    assert_eq!(names(&index, "widget 48250"), ["stock.xlsx"]);
    let hit = index.search("48250", 5).unwrap();
    assert_eq!(hit[0].snippet, "Widget 48250 0.1");
    let body = index.file(hit[0].id).unwrap().body;
    assert_eq!(body.trim_end(), "Widget 48250 0.1\nGadget 96500 overdue\nSprocket 1250\nUnused");
}

/// A small file can unpack to gigabytes. Parts past the limit for the whole document are not read.
#[test]
fn a_document_that_unpacks_to_too_much_is_read_only_so_far() {
    let (_tmp, docs, _index) = setup();
    let filler = " ".repeat(30 * 1024 * 1024);
    let part = format!("<w:p><w:t>early</w:t></w:p>{filler}");
    let mut parts: Vec<(String, &str)> = (1..=10).map(|i| (format!("word/footer{i}.xml"), part.as_str())).collect();
    parts.push(("word/header99.xml".into(), "<w:t>toolate</w:t>"));
    // The parts are read in the order of their names, so the header comes last.
    let parts: Vec<(&str, &str)> = parts.iter().map(|(n, t)| (n.as_str(), *t)).collect();
    fs::write(docs.join("bomb.docx"), zip_of(&parts)).unwrap();
    let text = office::read(&docs.join("bomb.docx")).unwrap();
    assert!(text.contains("early") && !text.contains("toolate"));

    // One long text used over and over is cut like any other text.
    let strings = format!("<sst><si><t>{}</t></si></sst>", "x".repeat(1024 * 1024));
    let cells = format!("<row>{}</row>", r#"<c t="s"><v>0</v></c>"#.repeat(5000));
    fs::write(docs.join("repeat.xlsx"), zip_of(&[("xl/sharedStrings.xml", &strings), ("xl/worksheets/sheet1.xml", &cells)])).unwrap();
    assert_eq!(office::read(&docs.join("repeat.xlsx")).unwrap().len(), 5 * 1024 * 1024);
}

/// A book of the given chapters, stored unpacked so that one can be damaged.
fn book(chapters: &[(&str, &[u8])], damaged: &str) -> Vec<u8> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, bytes) in chapters {
        zip.start_file(*name, stored).unwrap();
        zip.write_all(bytes).unwrap();
    }
    let mut bytes = zip.finish().unwrap().into_inner();
    // Changed after its checksum was taken, so this one cannot be read.
    while let Some(at) = bytes.windows(damaged.len()).position(|w| w == damaged.as_bytes()) {
        bytes[at] ^= 1;
    }
    bytes
}

#[test]
fn one_unreadable_part_of_a_document_loses_only_itself() {
    let (_tmp, docs, mut index) = setup();
    let chapters: [(&str, &[u8]); 5] = [
        ("c1.xhtml", b"<p>gooseberry</p>"),
        ("c2.xhtml", b"<p>mulberry</p>"),
        ("c3.xhtml", b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><p>cr\xe8me</p>"),
        ("c4.xhtml", b"<p>stray \xff byte, elderberry</p>"),
        ("c5.xhtml", b"\xff\xfe<\0p\0>\0q\0u\0i\0n\0c\0e\0<\0/\0p\0>\0"),
    ];
    fs::write(docs.join("some.epub"), book(&chapters, "mulberry")).unwrap();
    fs::write(docs.join("none.epub"), book(&chapters[1..2], "mulberry")).unwrap();
    let report = refresh(&mut index);
    assert_eq!((report.added, report.failed), (1, 1));
    for word in ["gooseberry", "crème", "elderberry", "quince"] {
        assert_eq!(names(&index, word), ["some.epub"], "{word}");
    }
    assert!(names(&index, "mulberry").is_empty());
}

#[test]
fn reads_email_files_with_encoded_headers_and_multipart_bodies() {
    let (_tmp, docs, mut index) = setup();
    let plain = "From: Shop <help@shop.example.com>\r\nTo: me@example.com\r\nSubject: =?UTF-8?B?UmVjZWlwdCBmb3IgeW91ciBrZXR0bGU=?=\r\nDate: Mon, 3 Mar 2026 10:00:00 +0000\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\nYour order AB-445566 shipped. Caf=C3=A9 voucher=\r\n inside.\r\n";
    let multi = "From: a@example.com\nSubject: Trip\nContent-Type: multipart/alternative; boundary=\"XX\"\n\n--XX\nContent-Type: text/html\n\n<p>html only passport</p>\n--XX\nContent-Type: text/plain\nContent-Transfer-Encoding: base64\n\ncGxhaW4gYm9hcmRpbmcgcGFzcw==\n--XX\nContent-Type: application/pdf\nContent-Disposition: attachment; filename=\"x.pdf\"\nContent-Transfer-Encoding: base64\n\nJVBERi0xLjQ=\n--XX--\n";
    fs::write(docs.join("order.eml"), plain).unwrap();
    fs::write(docs.join("trip.eml"), multi).unwrap();
    assert_eq!(refresh(&mut index).added, 2);
    assert_eq!(names(&index, "receipt for your kettle"), ["order.eml"], "encoded subject");
    assert_eq!(names(&index, "AB-445566"), ["order.eml"]);
    assert_eq!(names(&index, "café voucher inside"), ["order.eml"], "quoted-printable and soft line breaks");
    assert_eq!(names(&index, "plain boarding pass"), ["trip.eml"], "the plain part, decoded");
    assert!(names(&index, "passport").is_empty(), "the html copy and attachments are not used when plain text exists");
    assert_eq!(names(&index, "help@shop.example.com"), ["order.eml"]);
}

#[test]
fn emails_in_older_encodings_keep_their_letters() {
    let (_tmp, docs, _index) = setup();
    let read = |bytes: &[u8]| {
        fs::write(docs.join("m.eml"), bytes).unwrap();
        mail::read(bytes)
    };
    // Plain bytes, quoted-printable and base64 in the body; raw and encoded words in the headers.
    let latin = read(b"Subject: =?ISO-8859-1?Q?Andr=E9?= =?iso-8859-1?B?IOl06Q==?=\nFrom: Ren\xe9e <r@example.com>\nContent-Type: text/plain; charset=ISO-8859-1\n\nna\xefve gar\xe7on\n");
    assert_eq!(latin, "From: Renée <r@example.com>\nSubject: André été\n\nnaïve garçon\n");
    let qp = read(b"Content-Type: text/plain; charset=\"windows-1252\"\nContent-Transfer-Encoding: quoted-printable\n\n=93quoted=94 =96 5=80 caf=\n=E9\n");
    assert_eq!(qp.trim(), "“quoted” – 5€ café");
    let base64 = read(b"Content-Type: text/html; charset=iso-8859-15\nContent-Transfer-Encoding: base64\n\nPHA+pCA1IL12cmUgqDwvcD4=\n");
    assert_eq!(base64.trim(), "€ 5 œvre š");
    let multi = read(b"Content-Type: multipart/mixed; boundary=b\n\n--b\nContent-Type: text/plain; charset=cp1252\nContent-Transfer-Encoding: 8bit\n\n\x8cuvre\n--b--\n");
    assert_eq!(multi.trim(), "Œuvre");
    // UTF-8 is as before, also a letter whose last byte looks like a space in the old encodings.
    let utf8 = read("Subject: voil\u{e0}\nContent-Type: text/plain\n\nd\u{e9}j\u{e0}\n".as_bytes());
    assert_eq!(utf8, "Subject: voil\u{e0}\n\nd\u{e9}j\u{e0}\n");
    // Without a charset, or with an unknown one, nothing breaks.
    assert_eq!(read(b"To: a\n\nplain \xe9t\xe9\n").trim(), "To: a\n\nplain été");
    assert_eq!(read(b"Content-Type: text/plain; charset=x-unknown\n\nok \xe9\n").trim(), "ok \u{fffd}");
    for bad in ["=", "=4", "=é", "=+5", "a=\r", "=?iso-8859-1?q?=", "=?"] {
        read(format!("Subject: {bad}\nContent-Transfer-Encoding: quoted-printable\n\n{bad}").as_bytes());
    }
}

#[test]
fn suggests_words_and_counts_files_by_month() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("a.txt"), "invoice invoicing inventory ink\n").unwrap();
    fs::write(docs.join("b.txt"), "invoice again, 100%_sure\n").unwrap();
    let old = docs.join("old.txt");
    fs::write(&old, "kettle\n").unwrap();
    // 2026-03-14 12:00 UTC.
    let when = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_773_489_600);
    fs::File::options().write(true).open(&old).unwrap().set_modified(when).unwrap();
    refresh(&mut index);

    assert_eq!(index.suggest("inv", 5).unwrap(), ["invoice", "inventory", "invoicing"]);
    assert_eq!(index.suggest("invoic", 5).unwrap(), ["invoice", "invoicing"]);
    assert!(index.suggest("invoice", 5).unwrap().is_empty(), "the word itself is not suggested");
    assert!(index.suggest("i", 5).unwrap().is_empty(), "one letter is too little");
    assert!(index.suggest("%%", 5).unwrap().is_empty(), "wildcards are literal");

    let months = index.timeline(12).unwrap();
    assert_eq!(months.iter().map(|(_, n)| n).sum::<usize>(), 3);
    assert_eq!(months.last().unwrap(), &("2026-03".to_owned(), 1));
    // The month chips search with date:YYYY-MM.
    assert_eq!(names(&index, "date:2026-03"), ["old.txt"]);
    assert_eq!(names(&index, "kettle date:2026-04"), Vec::<String>::new());
}

/// The picture model, a stand-in that sees only average colour, finds pictures by colour words.
#[test]
fn pictures_are_found_by_words() {
    let (tmp, docs, mut index) = setup();
    for (name, rgb) in [("a.png", [220u8, 20, 20]), ("b.png", [20, 20, 220]), ("c.png", [20, 220, 20])] {
        image::RgbImage::from_pixel(64, 64, image::Rgb(rgb)).save(docs.join(name)).unwrap();
    }
    for (i, name) in ["a.png", "b.png", "c.png"].iter().enumerate() {
        let path = docs.join(name).to_string_lossy().into_owned();
        index
            .db
            .execute(
                "INSERT INTO files (id, path, kind, mtime, size, failed, pages) VALUES (?1, ?2, 'image', 0, 0, 0, '[]')",
                params![i as i64 + 1, path],
            )
            .unwrap();
    }
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pictures");
    index.set_clip(Some(Arc::new(Clip::load(&dir).unwrap())));
    assert_eq!(index.embed_pictures(2).unwrap(), 1);
    assert_eq!(index.embed_pictures(2).unwrap(), 0);
    for (word, file) in [("red", "a.png"), ("blue", "b.png"), ("green", "c.png")] {
        let found = index.pictures(word, &Scope::default()).unwrap();
        assert_eq!(found.len(), 1, "{word}");
        assert!(found[0].path.ends_with(file), "{word}: {}", found[0].path);
        assert_eq!(found[0].score, Some(100));
    }
    // Words the model does not know match nothing.
    assert!(index.pictures("zebra", &Scope::default()).unwrap().is_empty());
    // A chosen folder or type holds for pictures too, and a better match elsewhere does not hide those inside.
    let sub = docs.join("sub");
    let path = sub.join("d.png").to_string_lossy().into_owned();
    index.db.execute("UPDATE files SET path = ?1 WHERE id = 1", [path]).unwrap();
    let inside = sub.to_string_lossy().into_owned();
    let found = |word: &str, scope: &Scope| index.pictures(word, scope).unwrap().iter().map(|h| h.id).collect::<Vec<_>>();
    assert_eq!(found("red", &Scope { folder: Some(&inside), ..Scope::default() }), [1]);
    assert!(found("blue", &Scope { folder: Some(&inside), ..Scope::default() }).is_empty());
    assert!(found("red", &Scope { kind: Some("pdf"), ..Scope::default() }).is_empty());
    drop(tmp);
}

#[test]
fn folders_inside_folders_do_not_stop_the_scan() {
    let (tmp, docs, mut index) = setup();
    let shots = docs.join("Screenshots");
    let deep = shots.join("2026/december");
    fs::create_dir_all(&deep).unwrap();
    fs::write(docs.join("top.txt"), "pinecone top").unwrap();
    fs::write(shots.join("mid.txt"), "pinecone middle").unwrap();
    fs::write(deep.join("low.txt"), "pinecone low").unwrap();
    // The inner folders, and one file inside them, are also added on their own.
    index.add_root(&shots).unwrap();
    index.add_root(&deep).unwrap();
    index.add_root(&deep.join("low.txt")).unwrap();

    let first = refresh(&mut index);
    assert_eq!(first.added, 3);
    assert_eq!(names(&index, "pinecone"), ["low.txt", "mid.txt", "top.txt"]);

    // A later scan must not fail on files it already knows, and must still see new ones.
    fs::write(shots.join("fresh.txt"), "pinecone fresh").unwrap();
    let second = index.refresh(None, &mut |_, _, _, _| true).expect("a rescan with nested folders must not fail");
    assert_eq!((second.added, second.unchanged, second.failed), (1, 3, 0));
    assert_eq!(names(&index, "pinecone").len(), 4);

    // Taking the outer folder away keeps what the inner ones still cover.
    index.remove_root(&docs.canonicalize().unwrap().to_string_lossy()).unwrap();
    refresh(&mut index);
    assert_eq!(names(&index, "pinecone"), ["fresh.txt", "low.txt", "mid.txt"]);
    drop(tmp);
}

#[test]
fn reads_common_code_files_only_when_asked_and_drops_them_when_turned_off() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("notes.md"), "marmot notes").unwrap();
    for (name, body) in [("tool.py", "# marmot"), ("main.rs", "// marmot"), ("run.sh", "# marmot"), ("lib.c", "/* marmot */"), ("App.java", "// marmot"), ("page.tsx", "// marmot")] {
        fs::write(docs.join(name), body).unwrap();
    }
    let off = refresh(&mut index);
    assert_eq!(names(&index, "marmot"), ["notes.md"]);
    assert_eq!(off.skipped_code, 6);

    index.set_setting("include_code", "true").unwrap();
    let on = refresh(&mut index);
    assert_eq!(on.added, 6);
    assert_eq!(names(&index, "marmot").len(), 7);

    index.set_setting("include_code", "false").unwrap();
    refresh(&mut index);
    assert_eq!(names(&index, "marmot"), ["notes.md"]);

    // And on again: they come back, which is what the switch promises.
    index.set_setting("include_code", "true").unwrap();
    refresh(&mut index);
    assert_eq!(names(&index, "marmot").len(), 7);
}

/// The type rules are for what is found inside folders, not for a file the user points at.
#[test]
fn a_file_added_by_itself_is_read_whatever_its_type() {
    let (tmp, docs, mut index) = setup();
    let docs = docs.canonicalize().unwrap();
    fs::create_dir_all(docs.join("app/.cache")).unwrap();
    fs::write(docs.join("app/Cargo.toml"), "").unwrap();
    let alone = tmp.path().join("alone.json");
    let asked = [alone.clone(), docs.join("data.json"), docs.join("app/page.html"), docs.join("app/.cache/kept.json"), docs.join("IMG_1.jpg")];
    for path in asked.iter().chain([&docs.join("other.json"), &docs.join("IMG_2.jpg")]) {
        fs::write(path, "narwhal").unwrap();
    }
    for path in &asked {
        index.add_root(path).unwrap();
    }
    let kept = ["alone.json", "data.json", "kept.json", "page.html"];
    let first = refresh(&mut index);
    assert_eq!(names(&index, "narwhal"), kept);
    assert_eq!(first.skipped_photos, 1, "the photo that was added by itself has its text read");
    let again = refresh(&mut index);
    // The two pictures are there too, without their text.
    assert_eq!((again.added, again.removed, again.unchanged), (0, 0, 6));
    assert_eq!(names(&index, "narwhal"), kept);

    fs::write(docs.join("film.mp4"), "x").unwrap();
    assert!(index.add_root(&docs.join("film.mp4")).is_err());
}

/// A made-up home, so nothing real is ever looked at.
#[cfg(unix)]
#[test]
fn whatever_holds_the_home_folder_is_refused_like_it() {
    let (tmp, _docs, index) = setup();
    let base = tmp.path().canonicalize().unwrap();
    let home = base.join("people/me");
    fs::create_dir_all(home.join("docs")).unwrap();
    fs::create_dir_all(base.join("people/meadow")).unwrap();
    std::os::unix::fs::symlink(base.join("people"), base.join("link")).unwrap();
    let add = |path: PathBuf, home: &Path| index.add_root_under(&path, Some(home)).is_ok();
    for refused in [home.clone(), base.join("people"), base.clone(), base.join("link"), PathBuf::from("/")] {
        assert!(!add(refused.clone(), &home), "{}", refused.display());
    }
    // The same when the home folder is itself reached through a link.
    assert!(!add(base.join("people"), &base.join("link/me")));
    assert!(add(home.join("docs"), &home));
    assert!(add(base.join("people/meadow"), &home));
}

#[test]
fn skips_virtual_environments_and_forgets_ones_already_indexed() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("mine.py"), "# mine kestrel").unwrap();
    // A virtual environment under any name, and an installed library folder.
    let env = docs.join("project/env/lib/python3/site-packages/somelib");
    fs::create_dir_all(&env).unwrap();
    fs::write(docs.join("project/env/pyvenv.cfg"), "home = /usr/bin").unwrap();
    fs::write(env.join("lib.py"), "# library kestrel").unwrap();
    fs::create_dir_all(docs.join("other/site-packages")).unwrap();
    fs::write(docs.join("other/site-packages/pkg.py"), "# package kestrel").unwrap();
    fs::write(docs.join("project/app.py"), "# app kestrel").unwrap();
    index.set_setting("include_code", "true").unwrap();
    refresh(&mut index);
    assert_eq!(names(&index, "kestrel"), ["app.py", "mine.py"]);

    // Something indexed before the rule existed is forgotten on the next scan, files untouched.
    let old = docs.join("project/env/lib/stale.py");
    fs::write(&old, "# stale kestrel").unwrap();
    index.db.execute("DELETE FROM roots", []).unwrap();
    index.add_root(&docs.join("project/env/lib")).unwrap();
    refresh(&mut index);
    assert_eq!(names(&index, "kestrel"), ["stale.py"]);
    index.db.execute("DELETE FROM roots", []).unwrap();
    index.add_root(&docs).unwrap();
    refresh(&mut index);
    assert_eq!(names(&index, "kestrel"), ["app.py", "mine.py"]);
    assert!(old.exists());
}

#[test]
fn a_renamed_or_deleted_file_follows_on_the_next_scan() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("before.txt"), "tangerine receipt").unwrap();
    fs::write(docs.join("gone.txt"), "tangerine other").unwrap();
    refresh(&mut index);
    assert_eq!(names(&index, "tangerine"), ["before.txt", "gone.txt"]);

    fs::rename(docs.join("before.txt"), docs.join("after.txt")).unwrap();
    fs::remove_file(docs.join("gone.txt")).unwrap();
    refresh(&mut index);
    assert_eq!(names(&index, "tangerine"), ["after.txt"]);
}

#[test]
fn a_scan_can_be_stopped_between_files() {
    let (_tmp, docs, mut index) = setup();
    for n in 0..5 {
        fs::write(docs.join(format!("f{n}.txt")), format!("quince {n}")).unwrap();
    }
    // Stopping early (a pause, or the charger being unplugged) must leave a usable index, and a later scan finishes.
    let mut seen = 0;
    let _ = index.refresh(None, &mut |_, _, _, _| {
        seen += 1;
        seen < 2
    });
    refresh(&mut index);
    assert_eq!(names(&index, "quince").len(), 5);
}

#[test]
fn very_large_photos_are_shrunk_for_reading_but_screenshots_are_not() {
    let photo = image::DynamicImage::new_rgb8(6000, 8000);
    let small = extract::fit_for_reading(photo);
    assert_eq!((small.width(), small.height()), (2400, 3200));
    let phone_screenshot = image::DynamicImage::new_rgb8(1080, 2400);
    assert_eq!(extract::fit_for_reading(phone_screenshot).width(), 1080);
    let long_capture = image::DynamicImage::new_rgb8(1080, 20000);
    assert_eq!(extract::fit_for_reading(long_capture).height(), 20000);
    let desktop_4k = image::DynamicImage::new_rgb8(3840, 2160);
    assert_eq!(extract::fit_for_reading(desktop_4k).width(), 3840);
}

#[test]
fn a_file_that_takes_too_long_is_given_up_on_and_told_to_stop() {
    let mut late = Vec::new();
    // Quick work comes back as it is.
    let quick = run_within(Duration::from_secs(5), &mut late, |_| 7).expect("quick work is not too slow");
    assert_eq!(quick.unwrap(), 7);
    assert!(late.is_empty());
    // Work that panics is a failure, not a hang and not "too slow".
    let broken = run_within(Duration::from_secs(5), &mut late, |_| -> i32 { panic!("bad file") });
    assert!(matches!(broken, Some(Err(_))));
    // Work that never ends on its own is walked away from, after being told to stop.
    let started = Instant::now();
    let slow = run_within(Duration::from_millis(200), &mut late, |cancel| {
        while !cancel.load(std::sync::atomic::Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    assert!(slow.is_none(), "work past the limit must be reported as too slow");
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(late.len(), 1);
    // The abandoned thread notices the stop and ends, and the next file can then start.
    wait_for_late(&mut late, Duration::from_secs(5));
    assert!(late.is_empty(), "a stopped thread must be gone before the next file is read");
}

#[test]
fn screenshots_are_told_from_camera_photos() {
    let yes = ["Screenshot_20260101.jpg", "Screenshot from 2026-01-01 10-00-00.png", "Screen Shot 2020.jpeg", "scan.tiff", "chat.PNG", "a/b/export.webp"];
    let no = ["IMG_1234.jpg", "IMG-20260101-WA0001.jpg", "PXL_20260101.JPG", "DSC00012.jpeg", "photo.heic", "20260101_101010.jpg"];
    assert!(yes.iter().all(|n| extract::looks_like_screenshot(Path::new(n))), "screenshots and software-made pictures are read");
    assert!(no.iter().all(|n| !extract::looks_like_screenshot(Path::new(n))), "camera photos wait for the all pictures choice");
}

#[test]
fn camera_photos_are_stored_without_their_text_unless_asked_for() {
    let (_tmp, docs, mut index) = setup();
    for (i, name) in ["IMG_1.jpg", "IMG_2.jpg", "Screenshot_1.png"].iter().enumerate() {
        picture(docs.join(name), i as u32);
    }
    let mut seen = 0;
    let report = index.refresh(None, &mut |_, _, _, _| {
        seen += 1;
        true
    });
    let report = report.unwrap();
    // Without the text models, the screenshot is stored too and waits for them.
    assert_eq!((report.added, report.failed, report.skipped_photos, seen), (3, 0, 2, 3));
    assert_eq!(number(&index, "SELECT count(*) FROM files WHERE partial = 1 AND failed = 0 AND thumb IS NOT NULL AND hash != ''"), 3);
    assert_eq!(number(&index, "SELECT count(*) FROM files WHERE pages = '[[]]'"), 3);
    assert_eq!(names(&index, "IMG_1"), ["IMG_1.jpg"]);
    let report = refresh(&mut index);
    assert_eq!((report.unchanged, report.skipped_photos), (3, 2), "nothing to do while the models are missing");
    index.set_setting("photos", "all").unwrap();
    let report = refresh(&mut index);
    assert_eq!((report.unchanged, report.skipped_photos), (3, 0), "all pictures means no photo is left out");
}

/// A small picture that differs for each `n`.
fn picture(path: PathBuf, n: u32) {
    image::RgbImage::from_fn(64, 48, |x, y| image::Rgb([(x * (n + 2)) as u8, (y * 5) as u8, (n * 40) as u8])).save(path).unwrap();
}

/// Choosing all pictures reads the stored ones, without losing what was learned about how they look.
#[test]
fn a_stored_photo_has_its_text_read_later_and_keeps_its_vector() {
    let Ok(models) = ocr::models_dir() else { return };
    let Ok(engine) = Ocr::load(&models) else {
        eprintln!("skipped: the text recognition models are not here");
        return;
    };
    let engine = Arc::new(engine);
    let (_tmp, docs, mut index) = setup();
    picture(docs.join("IMG_1.jpg"), 1);
    let read = |index: &mut Index| index.refresh(Some(&engine), &mut |_, _, _, _| true).unwrap();
    assert_eq!(read(&mut index).added, 1);
    index.db.execute("INSERT INTO image_vecs (id, vec) SELECT id, x'01' FROM files", []).unwrap();
    assert_eq!(read(&mut index).unchanged, 1);
    index.set_setting("photos", "all").unwrap();
    assert_eq!(read(&mut index).updated, 1);
    assert_eq!(number(&index, "SELECT count(*) FROM files WHERE partial = 0"), 1);
    assert_eq!(number(&index, "SELECT count(*) FROM image_vecs"), 1);
    // Going back keeps what was read, also when the file is looked at again.
    index.set_setting("photos", "screenshots").unwrap();
    assert_eq!(read(&mut index).unchanged, 1);
    index.reread_all().unwrap();
    assert_eq!(read(&mut index).updated, 1);
    assert_eq!(number(&index, "SELECT count(*) FROM files WHERE partial = 0"), 1);
    // Without the models, what was read is left as it is.
    index.reread_all().unwrap();
    assert_eq!(refresh(&mut index).updated, 0);
    assert_eq!(number(&index, "SELECT count(*) FROM files WHERE partial = 0"), 1);
}

#[test]
fn an_unread_copy_never_lends_its_empty_text() {
    let (_tmp, docs, mut index) = setup();
    picture(docs.join("IMG_1.jpg"), 1);
    refresh(&mut index);
    let hash: String = index.db.query_row("SELECT hash FROM files", [], |r| r.get(0)).unwrap();
    assert!(index.reusable(&hash, "/elsewhere.jpg").is_none());
    index.db.execute("UPDATE files SET partial = 0", []).unwrap();
    assert!(index.reusable(&hash, "/elsewhere.jpg").is_some());
}

#[test]
fn a_file_too_large_to_read_is_found_by_its_name_until_it_shrinks() {
    let (_tmp, docs, mut index) = setup();
    let large = |name: &str, bytes: u64| fs::File::create(docs.join(name)).unwrap().set_len(bytes).unwrap();
    large("holiday.jpg", Kind::Image.max_bytes() + 1);
    large("manual.pdf", Kind::Pdf.max_bytes() + 1);
    large("server.log", Kind::Text.max_bytes() + 1);
    let report = refresh(&mut index);
    assert_eq!((report.added, report.failed, report.skipped_photos), (3, 0, 0));
    assert_eq!(number(&index, "SELECT count(*) FROM files WHERE partial = 2 AND failed = 0 AND thumb IS NULL AND pages = '[]' AND hash = ''"), 3);
    assert_eq!(number(&index, "SELECT count(*) FROM texts WHERE length(body) - length(replace(body, char(10), '')) = 1"), 3);
    assert_eq!(names(&index, "manual"), ["manual.pdf"]);
    assert_eq!(index.too_large_count().unwrap(), 3);
    assert_eq!(index.backfill_hashes(10).unwrap(), 0);
    index.retry_failed().unwrap();
    assert_eq!(refresh(&mut index).unchanged, 3);
    fs::write(docs.join("server.log"), "short now, with gooseberry").unwrap();
    assert_eq!(refresh(&mut index).updated, 1);
    assert_eq!(names(&index, "gooseberry"), ["server.log"]);
    assert_eq!(index.too_large_count().unwrap(), 2);
}

#[test]
fn a_file_that_grew_past_the_size_limit_loses_its_old_text() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("server.log"), "gooseberry").unwrap();
    refresh(&mut index);
    assert_eq!(names(&index, "gooseberry"), ["server.log"]);
    fs::OpenOptions::new().write(true).open(docs.join("server.log")).unwrap().set_len(Kind::Text.max_bytes() + 1).unwrap();
    assert_eq!(refresh(&mut index).updated, 1);
    assert!(names(&index, "gooseberry").is_empty());
    assert_eq!(names(&index, "server"), ["server.log"]);
}

#[test]
fn an_index_without_the_partial_column_gets_it_in_place() {
    let (tmp, docs, mut index) = setup();
    fs::write(docs.join("a.txt"), "gooseberry").unwrap();
    refresh(&mut index);
    index.db.execute_batch("ALTER TABLE files DROP COLUMN partial; PRAGMA user_version = 2").unwrap();
    drop(index);
    let mut index = Index::open(&tmp.path().join("db/index.db")).unwrap();
    assert_eq!(number(&index, "SELECT partial FROM files"), 0);
    assert_eq!(refresh(&mut index).unchanged, 1);
}

#[test]
fn wordless_photos_fold_only_when_nearly_the_same() {
    let look = |hash, words: &[&str]| Look { hash, words: words.iter().map(|w| w.to_string()).collect() };
    let photo = 0x00ff_00ff_00ff_00ff;
    assert!(look(photo, &[]).matches(&look(photo ^ 0b111, &[])));
    assert!(!look(photo, &[]).matches(&look(photo ^ 0b11111, &[])), "different photos stay apart");
    assert!(look(photo, &["menu"]).matches(&look(photo ^ 0b11111, &["menu"])));
}

/// Reading thousands of screenshots can take hours, and photos must be found before that is over.
#[test]
fn unread_photos_come_before_scans_and_are_found_by_what_they_show_at_once() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("note.txt"), "a note").unwrap();
    fs::write(docs.join("scan.pdf"), "not really a PDF").unwrap();
    image::RgbImage::from_pixel(64, 48, image::Rgb([220, 20, 20])).save(docs.join("IMG_1.jpg")).unwrap();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pictures");
    index.set_clip(Some(Arc::new(Clip::load(&dir).unwrap())));
    let mut order = Vec::new();
    // Stopped right after the photo, as if the rest took hours.
    index
        .refresh(None, &mut |_, _, path, _| {
            order.push(path.rsplit('/').next().unwrap().to_owned());
            !path.ends_with("scan.pdf")
        })
        .unwrap();
    assert_eq!(order, ["note.txt", "IMG_1.jpg", "scan.pdf"]);
    assert_eq!(index.pictures("red", &Scope::default()).unwrap().len(), 1);
    // The vector is not thrown away by the later look at the pictures that wait.
    let revision = |index: &Index| index.setting("picture_revision").unwrap();
    let before = revision(&index);
    assert_eq!(index.embed_pictures(8).unwrap(), 0);
    assert_eq!(revision(&index), before);
}

#[test]
fn a_picture_too_large_to_read_gets_no_vector() {
    let (_tmp, docs, mut index) = setup();
    fs::File::create(docs.join("huge.png")).unwrap().set_len(Kind::Image.max_bytes() + 1).unwrap();
    refresh(&mut index);
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pictures");
    index.set_clip(Some(Arc::new(Clip::load(&dir).unwrap())));
    assert_eq!(index.embed_pictures(8).unwrap(), 0);
    assert_eq!(number(&index, "SELECT count(*) FROM image_vecs"), 0);
}

#[test]
fn shrinking_the_index_keeps_every_file_searchable() {
    let (_tmp, docs, mut index) = setup();
    for n in 0..40 {
        fs::write(docs.join(format!("note{n}.txt")), format!("rhubarb crumble number {n} ").repeat(200)).unwrap();
    }
    refresh(&mut index);
    // Words with a meaning vector, which nothing uses while meaning search is off.
    index.db.execute("INSERT INTO word_vecs (word, vec) VALUES ('rhubarb', x'00000000')", []).unwrap();
    // Re-reading and removing leave pieces and free pages behind.
    index.reread_all().unwrap();
    refresh(&mut index);
    for n in 0..30 {
        fs::remove_file(docs.join(format!("note{n}.txt"))).unwrap();
    }
    refresh(&mut index);
    let (before, _) = index.sizes().unwrap();
    // Without room on the disk it refuses, and changes nothing.
    assert!(index.shrink(true, Some(0)).unwrap_err().to_string().contains("free disk space"));
    assert_eq!(index.db.query_row("SELECT count(*) FROM word_vecs", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    let report = index.shrink(true, None).unwrap();
    assert_eq!(report.before, before);
    assert!(report.after < report.before, "removed files and old pieces must give space back: {report:?}");
    assert_eq!(report.meaning_removed, 1);
    assert_eq!(names(&index, "rhubarb").len(), 10, "what is still there is still found");
    assert_eq!(index.db.query_row("SELECT count(*) FROM word_vecs", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    // Shrinking twice in a row is harmless.
    assert!(index.shrink(false, None).is_ok());
}

#[test]
fn files_skipped_as_too_slow_are_counted_listed_and_not_retried_at_every_start() {
    let (_tmp, docs, mut index) = setup();
    let (slow, broken) = (docs.join("slow.txt"), docs.join("broken.txt"));
    fs::write(&slow, "x").unwrap();
    fs::write(&broken, "x").unwrap();
    // Stored with the file's real time and size, as a scan would, so it counts as unchanged.
    let item = |path: &Path| {
        let meta = fs::metadata(path).unwrap();
        let mtime = meta.modified().unwrap().duration_since(UNIX_EPOCH).unwrap().as_nanos() as i64;
        Pending { path: path.to_str().unwrap().into(), kind: Kind::Text, mtime, size: meta.len() as i64, old: None, partial: 0 }
    };
    index.store(&item(&slow), &extract::Extracted::default(), FAILED_SLOW, None).unwrap();
    index.store(&item(&broken), &extract::Extracted::default(), FAILED_READ, None).unwrap();
    let counts = index.counts().unwrap();
    assert_eq!((counts.failed, counts.slow), (1, 1));
    assert_eq!(index.failed_count().unwrap(), 2);
    assert_eq!(index.slow_count().unwrap(), 1);
    assert_eq!(index.slow_paths(10).unwrap(), vec![slow.to_str().unwrap().to_owned()]);
    assert_eq!(index.failed_paths(10).unwrap(), vec![broken.to_str().unwrap().to_owned()], "the slow one has its own list");
    // Starting again gives the broken file another try, but not the slow one.
    index.retry_failed().unwrap();
    let report = refresh(&mut index);
    assert_eq!(report.slow, 0);
    assert_eq!(index.slow_count().unwrap(), 1, "a slow file stays skipped until it changes");
    assert_eq!(index.counts().unwrap().failed, 0, "the broken file was read again, and this time it worked");
}

/// A long scan is not lost at the time limit: what was read is kept, and the file is not read over and over.
#[test]
fn a_file_that_is_too_slow_keeps_what_was_read_of_it() {
    let (_tmp, docs, mut index) = setup();
    let path = docs.join("scan.pdf");
    fs::write(&path, tiny_pdf("x")).unwrap();
    let mut late = Vec::new();
    let (data, failed, _) = read_within(Duration::from_millis(300), &mut late, || {
        let line = TextLine { text: "gooseberry".into(), x0: 0.1, y0: 0.1, x1: 0.5, y1: 0.2 };
        extract::hand_over(|h| h.so_far = Some(extract::Extracted { pages: vec![vec![], vec![line]], ..Default::default() }));
        while !ocr::cancelled() {
            std::thread::sleep(Duration::from_millis(10));
        }
        anyhow::bail!("stopped")
    });
    assert_eq!(failed, FAILED_SLOW);
    wait_for_late(&mut late, Duration::from_secs(5));
    let meta = fs::metadata(&path).unwrap();
    let mtime = meta.modified().unwrap().duration_since(UNIX_EPOCH).unwrap().as_nanos() as i64;
    let item = Pending { path: path.to_str().unwrap().into(), kind: Kind::Pdf, mtime, size: meta.len() as i64, old: None, partial: 0 };
    index.store(&item, &data, failed, None).unwrap();
    let hit = &index.search("gooseberry", 5).unwrap()[0];
    assert_eq!(index.file(hit.id).unwrap().pages.len(), 2, "the page numbers stay right");
    assert_eq!((index.counts().unwrap().slow, index.slow_count().unwrap()), (1, 1));
    index.retry_failed().unwrap();
    assert_eq!(refresh(&mut index).unchanged, 1);
}

#[test]
fn a_scan_stored_without_the_models_is_read_once_they_are_there() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("scan.pdf"), tiny_pdf("")).unwrap();
    fs::write(docs.join("typed.pdf"), tiny_pdf("A typed page with plenty of words on it, so no scan")).unwrap();
    assert_eq!(refresh(&mut index).added, 2);
    let waiting = "SELECT count(*) FROM files WHERE partial = 1 AND failed = 0";
    assert_eq!(number(&index, waiting), 1, "only the scan waits");
    assert_eq!(refresh(&mut index).unchanged, 2, "nothing to do while the models are missing");

    let Ok(engine) = ocr::models_dir().and_then(|dir| Ocr::load(&dir)) else {
        eprintln!("skipped: the text recognition models are not here");
        return;
    };
    let engine = Arc::new(engine);
    let read = |index: &mut Index| index.refresh(Some(&engine), &mut |_, _, _, _| true).unwrap();
    let report = read(&mut index);
    assert_eq!((report.updated, report.unchanged), (1, 1));
    // The page is blank: it has been looked at, and is not looked at again.
    assert_eq!(number(&index, waiting), 0);
    assert_eq!(read(&mut index).unchanged, 2);
}

/// A PDF with these pages. None is a page that is missing from the file, so it cannot be drawn.
fn pdf_with_gaps(pages: &[Option<&str>]) -> Vec<u8> {
    let font = 3;
    let kids: String = (0..pages.len()).map(|i| format!("{} 0 R ", 4 + i * 2)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", pages.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    for (i, page) in pages.iter().enumerate() {
        let stream = format!("BT /F1 24 Tf 72 700 Td ({}) Tj ET", page.unwrap_or_default());
        objects.push(match page {
            Some(_) => format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {} 0 R /Resources << /Font << /F1 {font} 0 R >> >> >>", 5 + i * 2),
            None => "null".to_owned(),
        });
        objects.push(format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()));
    }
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
fn a_page_that_cannot_be_drawn_loses_only_itself() {
    let (_tmp, docs, mut index) = setup();
    let typed = "A typed page about gooseberry jam and how to keep it";
    fs::write(docs.join("first.pdf"), pdf_with_gaps(&[None, Some(typed)])).unwrap();
    fs::write(docs.join("nothing.pdf"), pdf_with_gaps(&[None, None])).unwrap();
    let report = refresh(&mut index);
    assert_eq!((report.added, report.failed), (1, 1));
    assert_eq!(names(&index, "gooseberry"), ["first.pdf"]);

    let Ok(engine) = ocr::models_dir().and_then(|dir| Ocr::load(&dir)) else {
        eprintln!("skipped: the text recognition models are not here");
        return;
    };
    // Too little text to count as typed, so both pages go to text recognition.
    fs::write(docs.join("second.pdf"), pdf_with_gaps(&[Some("gooseberry"), None])).unwrap();
    let report = index.refresh(Some(&Arc::new(engine)), &mut |_, _, _, _| true).unwrap();
    assert_eq!(report.added, 1);
    assert_eq!(names(&index, "gooseberry"), ["first.pdf", "second.pdf"]);
}

fn number(index: &Index, sql: &str) -> i64 {
    index.db.query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn reading_the_same_text_again_does_not_grow_the_search_index() {
    let (_tmp, docs, mut index) = setup();
    for n in 0..30 {
        fs::write(docs.join(format!("note{n}.txt")), format!("rhubarb crumble number {n} ").repeat(50)).unwrap();
    }
    refresh(&mut index);
    let pieces = |index: &Index| (number(index, "SELECT count(*) FROM texts_data"), number(index, "SELECT sum(length(block)) FROM texts_data"));
    let before = pieces(&index);
    index.reread_all().unwrap();
    assert_eq!(refresh(&mut index).updated, 30);
    assert_eq!(pieces(&index), before, "the text is the same, so nothing is written to the search index");
    assert_eq!(index.setting(TIDY_COUNT).unwrap().as_deref(), Some("0"));
    assert_eq!(refresh(&mut index).unchanged, 30, "the new time and size are remembered");
    // A changed text is still replaced.
    fs::write(docs.join("note3.txt"), "a quite different gooseberry").unwrap();
    refresh(&mut index);
    assert_eq!(names(&index, "gooseberry"), ["note3.txt"]);
    assert_eq!(names(&index, "rhubarb").len(), 29);
}

#[test]
fn tidying_gives_space_back_by_itself_and_can_be_interrupted() {
    let (tmp, docs, mut index) = setup();
    let text = |n: usize| (0..60).map(|w| format!("word{} ", n * 7919 + w * 31)).collect::<String>() + "rhubarb";
    for n in 0..TIDY_AFTER as usize + 100 {
        fs::write(docs.join(format!("note{n}.txt")), text(n)).unwrap();
    }
    refresh(&mut index);
    assert!(!index.needs_tidy().unwrap(), "nothing was removed yet");
    for n in 0..TIDY_AFTER as usize {
        fs::remove_file(docs.join(format!("note{n}.txt"))).unwrap();
    }
    refresh(&mut index);
    assert!(index.needs_tidy().unwrap());
    let found = names(&index, "rhubarb");
    let (before, _) = index.sizes().unwrap();
    // One step at a time, so it is stopped at every point there is.
    let mut calls = 0;
    loop {
        let finished = index.tidy(&mut || false).unwrap();
        assert_eq!(names(&index, "rhubarb"), found, "searching works in between");
        calls += 1;
        if finished {
            break;
        }
        assert!(index.needs_tidy().unwrap(), "a stopped tidying is taken up again");
        assert!(calls < 1000, "it must come to an end");
    }
    assert!(calls > 2, "it stops when asked to");
    let (after, free) = index.sizes().unwrap();
    assert!(after * 2 < before, "most files are gone, so most of the space is too: {before} to {after}");
    assert_eq!(free, 0);
    assert_eq!(names(&index, "rhubarb"), found);
    assert!(!index.needs_tidy().unwrap());
    index.db.execute_batch("INSERT INTO texts(texts) VALUES ('integrity-check')").unwrap();
    drop(index);
    assert_eq!(Index::open(&tmp.path().join("db/index.db")).unwrap().count().unwrap(), 100);
}

#[test]
fn an_index_from_an_older_version_is_only_tidied_after_shrink() {
    let (_tmp, docs, mut index) = setup();
    index.db.execute("DELETE FROM settings WHERE key = ?1", [TIDY_COUNT]).unwrap();
    for n in 0..TIDY_AFTER as usize + 1 {
        fs::write(docs.join(format!("n{n}.txt")), "x").unwrap();
    }
    refresh(&mut index);
    fs::remove_dir_all(&docs).unwrap();
    fs::create_dir(&docs).unwrap();
    refresh(&mut index);
    assert!(!index.needs_tidy().unwrap());
    index.shrink(false, None).unwrap();
    assert_eq!(index.setting(TIDY_COUNT).unwrap().as_deref(), Some("0"), "from now on removals are counted");
}

#[test]
fn a_removed_picture_takes_its_vector_with_it_and_a_kept_one_does_not_lose_it() {
    let (_tmp, docs, mut index) = setup();
    let path = docs.join("a.png");
    let item = |old| Pending { path: path.to_str().unwrap().into(), kind: Kind::Image, mtime: 1, size: 1, old, partial: 0 };
    index.store(&item(None), &extract::Extracted::default(), 0, Some("one")).unwrap();
    let vectors = |index: &Index| number(index, "SELECT count(*) FROM image_vecs");
    index.db.execute("INSERT INTO image_vecs (id, vec) VALUES (1, x'01')", []).unwrap();
    index.store(&item(Some(1)), &extract::Extracted::default(), 0, Some("one")).unwrap();
    assert_eq!(vectors(&index), 1, "the same picture read again keeps what was learned about it");
    index.store(&item(Some(1)), &extract::Extracted::default(), 0, Some("two")).unwrap();
    assert_eq!(vectors(&index), 0, "a changed picture is looked at again");
    index.db.execute("INSERT INTO image_vecs (id, vec) VALUES (1, x'01')", []).unwrap();
    index.delete(&[1]).unwrap();
    assert_eq!(vectors(&index), 0, "the next file may get the same number");
    index.db.execute("INSERT INTO image_vecs (id, vec) VALUES (1, x'01')", []).unwrap();
    let revision = |index: &Index| index.setting("picture_revision").unwrap().unwrap().parse::<i64>().unwrap();
    let before = revision(&index);
    index.clear().unwrap();
    assert_eq!(vectors(&index), 0);
    assert!(revision(&index) > before, "a loaded copy of the vectors must notice");
}

#[test]
fn shrink_forgets_only_words_that_are_in_no_file() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("a.txt"), "gooseberry crumble").unwrap();
    fs::write(docs.join("b.txt"), "rhubarb crumble").unwrap();
    refresh(&mut index);
    fs::remove_file(docs.join("b.txt")).unwrap();
    refresh(&mut index);
    assert_eq!(index.shrink(false, None).unwrap().words_removed, 1);
    assert_eq!(index.suggest("goo", 5).unwrap(), ["gooseberry"]);
    assert_eq!(index.suggest("cru", 5).unwrap(), ["crumble"]);
    assert!(index.suggest("rhu", 5).unwrap().is_empty());
}

#[test]
fn emptying_the_index_gives_its_space_back() {
    let (_tmp, docs, mut index) = setup();
    for n in 0..20u64 {
        let text: String = (0..30_000u64).map(|w| format!("{:x} ", (n * 1_000_003 + w) * 7919 % 1_000_000_007)).collect();
        fs::write(docs.join(format!("n{n}.txt")), text).unwrap();
    }
    refresh(&mut index);
    let (before, _) = index.sizes().unwrap();
    index.clear().unwrap();
    assert!(index.needs_tidy().unwrap());
    assert!(index.tidy(&mut || true).unwrap());
    let (after, free) = index.sizes().unwrap();
    assert!(after * 10 < before && free == 0, "{before} to {after}, {free} free");
    assert!(!index.needs_tidy().unwrap());
    assert_eq!(refresh(&mut index).added, 20, "and everything can be read again");
}

#[test]
fn finds_exact_copies_and_says_when_they_share_a_folder() {
    let (_tmp, docs, mut index) = setup();
    fs::create_dir(docs.join("other")).unwrap();
    fs::write(docs.join("a.txt"), "same bytes").unwrap();
    fs::write(docs.join("b.txt"), "same bytes").unwrap();
    fs::write(docs.join("c.txt"), "one more").unwrap();
    fs::write(docs.join("other/c.txt"), "one more").unwrap();
    index.add_root(&docs).unwrap();
    index.refresh(None, &mut |_, _, _, _| true).unwrap();
    // Text files are not hashed as they are read, so the test says which ones are the same.
    index.db.execute("UPDATE files SET hash = (SELECT body FROM (SELECT rowid, substr(body, instr(body, char(10))) AS body FROM texts) WHERE rowid = files.id)", []).unwrap();
    let found = index.duplicates().unwrap();
    let shape: Vec<_> = found.iter().map(|g| (g.exact, g.same_folder, g.files.len())).collect();
    assert_eq!(shape, [(true, true, 2), (true, false, 2)]);
}

#[test]
fn reading_everything_again_reads_identical_copies_again() {
    let (_tmp, docs, mut index) = setup();
    for name in ["a.pdf", "b.pdf"] {
        fs::write(docs.join(name), tiny_pdf("quetzal")).unwrap();
    }
    refresh(&mut index);
    assert_eq!(names(&index, "quetzal"), ["a.pdf", "b.pdf"]);
    // As if an older version had read both of them badly.
    index.db.execute("UPDATE texts SET body = 'x.pdf' || char(10) || 'garbled'", []).unwrap();
    let hash: String = index.db.query_row("SELECT hash FROM files LIMIT 1", [], |r| r.get(0)).unwrap();
    index.reread_all().unwrap();
    assert!(index.reusable(&hash, "/elsewhere.pdf").is_none(), "a copy waiting to be read lends nothing");
    assert_eq!(refresh(&mut index).updated, 2);
    assert_eq!(names(&index, "quetzal"), ["a.pdf", "b.pdf"]);
    assert!(names(&index, "garbled").is_empty());
}

#[test]
fn categories_hold_only_what_they_name() {
    let (_tmp, _docs, index) = setup();
    let add = |path: &str, kind: &str, text: &str| {
        index.db.execute("INSERT INTO files (path, kind, mtime, size, failed, pages) VALUES (?1, ?2, 1, 1, 0, '[]')", params![path, kind]).unwrap();
        let name = path.rsplit('/').next().unwrap();
        index.db.execute("INSERT INTO texts (rowid, body) VALUES (?1, ?2)", params![index.db.last_insert_rowid(), format!("{name}\n{text}")]).unwrap();
    };
    let s = "/storage/emulated/0";
    add(&format!("{s}/Pictures/Screenshots/a.jpg"), "image", "your order has a new message");
    add(&format!("{s}/Pictures/Screenshot_2026_com.whatsapp.jpg"), "image", "chat");
    add(&format!("{s}/Pictures/screenshot tests/logo.png"), "image", "logo");
    add(&format!("{s}/DCIM/Camera/IMG_1.jpg"), "image", "do not order a ticket at the screen");
    add(&format!("{s}/Android/media/com.whatsapp/WhatsApp/Media/WhatsApp Images/w.jpg"), "image", "Payment successful\nTransaction\nID 4411 Rs. 250");
    add(&format!("{s}/Pictures/IMG-20260101-WA0001.jpg"), "image", "hello");
    add(&format!("{s}/Download/bill.pdf"), "pdf", "Tax Invoice GSTIN 22 Total amount ₹1,200.00");
    add(&format!("{s}/Download/train.pdf"), "pdf", "PNR 123 coach S4 berth 12 passenger");
    add(&format!("{s}/Download/code.txt"), "text", "invoice total amount paid $5, ticket seat gate");
    let check = |query: &str, expected: &[&str]| {
        assert_eq!(names(&index, query), expected, "{query}");
        let category = category::Category::of(query.split_once(':').unwrap().1).unwrap();
        assert_eq!(index.count_category(category).unwrap(), expected.len(), "the number shown is the number found: {query}");
    };
    check("is:screenshot", &["Screenshot_2026_com.whatsapp.jpg", "a.jpg"]);
    check("is:camera", &["IMG_1.jpg"]);
    check("is:whatsapp", &["IMG-20260101-WA0001.jpg", "w.jpg"]);
    check("is:receipt", &["bill.pdf", "w.jpg"]);
    check("is:ticket", &["train.pdf"]);
    check("is:document", &["bill.pdf", "code.txt", "train.pdf"]);
    check("is:download", &["bill.pdf", "code.txt", "train.pdf"]);
    for n in 0..3 {
        add(&format!("{s}/Pictures/Goa trip/{n}.jpg"), "image", "beach");
        add(&format!("{s}/Pictures/100/{n}.jpg"), "image", "x");
    }
    add(&format!("{s}/Pictures/One/1.jpg"), "image", "x");
    assert_eq!(index.albums(8, 2).unwrap(), [("Goa trip".to_owned(), 3)], "own folders only, not those of a category");
    assert_eq!(names(&index, "in:\"Goa trip\"").len(), 3);
    assert_eq!(names(&index, "is:download coach"), ["train.pdf"], "words narrow a category down");
}

/// Each search with the file it should put near the top. Run this before and after a ranking change.
#[test]
fn searches_find_the_file_they_should() {
    let (_tmp, docs, mut index) = setup();
    for (name, text) in [
        ("electricity-march.txt", "Electricity bill for March. Amount due 1240 rupees. Meter reading 4481."),
        ("electricity-april.txt", "Electricity bill for April. Amount due 990 rupees. Paid online."),
        ("flight-goa.txt", "Boarding pass. Flight to Goa, seat 14C, gate 7, departure 06:45."),
        ("train-pune.txt", "Train ticket to Pune. Coach B2, berth 41, PNR 8812004571."),
        ("rent-agreement.txt", "Rent agreement between landlord and tenant for eleven months. Deposit 50000."),
        ("resume.txt", "Resume. Skills: Rust, React, SQLite. Projects: search tool, diff viewer."),
        ("recipe-biryani.txt", "Chicken biryani recipe. Marinate with yogurt, layer rice, cook on low flame."),
        ("recipe-cake.txt", "Chocolate cake recipe. Flour, cocoa, sugar, eggs, bake for thirty minutes."),
        ("meeting-notes.txt", "Meeting notes. Launch moved to Friday. Priya writes the release notes."),
        ("wifi.txt", "Router setup. Network name Sunflower, the wifi password is on the back."),
        ("blood-report.txt", "Lab report. Haemoglobin 13.5, vitamin D low, cholesterol normal."),
        ("insurance.txt", "Health insurance policy number HX-2291. Premium 18000 a year."),
        ("laptop-invoice.txt", "Tax invoice. Laptop with 16 GB memory. Warranty two years. Total 72990."),
        ("phone-invoice.txt", "Tax invoice. Phone OnePlus, 256 GB storage. Warranty one year."),
        ("syllabus.txt", "Semester syllabus: operating systems, databases, computer networks."),
        ("os-notes.txt", "Operating systems notes. Processes, threads, deadlock and paging."),
        ("db-notes.txt", "Database notes. Transactions, isolation levels, write ahead log, deadlock."),
        ("passport.txt", "Passport renewal appointment on 12 January. Carry address proof."),
        ("gym.txt", "Gym membership receipt. Three months, paid by card."),
        ("todo.txt", "Buy milk. Call the plumber about the kitchen leak. Pay rent."),
    ] {
        fs::write(docs.join(name), text).unwrap();
    }
    refresh(&mut index);

    let searches = [
        ("electricity march", "electricity-march.txt"), ("meter reading", "electricity-march.txt"),
        ("april bill", "electricity-april.txt"), ("boarding pass", "flight-goa.txt"),
        ("goa", "flight-goa.txt"), ("pnr", "train-pune.txt"), ("berth pune", "train-pune.txt"),
        ("landlord", "rent-agreement.txt"), ("deposit", "rent-agreement.txt"), ("resume rust", "resume.txt"),
        ("biryani", "recipe-biryani.txt"), ("cocoa", "recipe-cake.txt"), ("release notes", "meeting-notes.txt"),
        ("launch friday", "meeting-notes.txt"), ("wifi password", "wifi.txt"), ("router", "wifi.txt"),
        ("vitamin", "blood-report.txt"), ("cholesterol", "blood-report.txt"), ("insurance premium", "insurance.txt"),
        ("HX-2291", "insurance.txt"), ("laptop warranty", "laptop-invoice.txt"), ("oneplus", "phone-invoice.txt"),
        ("256 gb", "phone-invoice.txt"), ("syllabus", "syllabus.txt"), ("paging", "os-notes.txt"),
        ("isolation", "db-notes.txt"), ("passport appointment", "passport.txt"), ("gym receipt", "gym.txt"),
        ("plumber", "todo.txt"), ("kitchen leak", "todo.txt"),
    ];
    let mut missed = Vec::new();
    for (words, wanted) in searches {
        let hits = index.search(words, 3).unwrap();
        if !hits.first().is_some_and(|h| h.path.ends_with(wanted)) {
            missed.push((words, wanted));
        }
    }
    assert!(missed.is_empty(), "not first: {missed:?}");
}

/// The app can be stopped at any moment while it reads. Nothing may be lost or broken by it.
#[test]
fn survives_being_stopped_while_reading() {
    const WHERE: &str = "FINDLING_CRASH_DIR";
    // The second copy of this test is the one that dies, part way through reading.
    if let Some(dir) = std::env::var_os(WHERE) {
        let mut index = Index::open(&PathBuf::from(dir).join("db/index.db")).unwrap();
        let mut done = 0;
        let _ = index.refresh(None, &mut |_, _, _, _| {
            done += 1;
            if done == 150 {
                std::process::abort();
            }
            true
        });
        return;
    }
    let (tmp, docs, index) = setup();
    for i in 0..400 {
        fs::write(docs.join(format!("{i}.txt")), format!("paper number {i} crashword")).unwrap();
    }
    drop(index);
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tests::survives_being_stopped_while_reading"])
        .env(WHERE, tmp.path())
        .output()
        .unwrap()
        .status;
    assert!(!status.success(), "the reader was meant to die");

    let mut index = Index::open(&tmp.path().join("db/index.db")).unwrap();
    let check: String = index.db.query_row("PRAGMA integrity_check", [], |r| r.get(0)).unwrap();
    assert_eq!(check, "ok");
    let kept = index.search("crashword", 1000).unwrap().len();
    assert!(kept > 0 && kept < 400, "stopped part way, so {kept} of 400 were kept");
    refresh(&mut index);
    assert_eq!(index.search("crashword", 1000).unwrap().len(), 400);
}

#[test]
fn merging_rankings_favours_files_that_both_have() {
    let (_tmp, docs, mut index) = setup();
    for name in ["a.txt", "b.txt", "c.txt"] {
        fs::write(docs.join(name), "kettle").unwrap();
    }
    refresh(&mut index);
    let all = |index: &Index| index.search("kettle", 3).unwrap();
    let ids: Vec<i64> = all(&index).iter().map(|h| h.id).collect();
    let pick = |wanted: &[usize]| {
        let mut hits = all(&index);
        hits.sort_by_key(|h| wanted.iter().position(|&w| ids[w] == h.id).unwrap_or(9));
        hits.retain(|h| wanted.iter().any(|&w| ids[w] == h.id));
        hits
    };
    // Third in the first list but also in the second: it moves to the top, and is listed once.
    let merged: Vec<i64> = fuse(vec![pick(&[0, 1, 2]), pick(&[2])]).iter().map(|h| h.id).collect();
    assert_eq!(merged, [ids[2], ids[0], ids[1]]);
    // Nothing in common: the lists take turns, the first list leading.
    let merged: Vec<i64> = fuse(vec![pick(&[0, 1]), pick(&[2])]).iter().map(|h| h.id).collect();
    assert_eq!(merged, [ids[0], ids[2], ids[1]]);
}

#[test]
fn any_word_search_also_finds_files_with_only_the_short_word() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("a.txt"), "go").unwrap();
    fs::write(docs.join("b.txt"), "rust").unwrap();
    fs::write(docs.join("c.txt"), "neither").unwrap();
    refresh(&mut index);
    let found = |input: &str, scope: &Scope| {
        index.search_in(input, scope, 20).unwrap().iter().map(|h| h.path.rsplit('/').next().unwrap().to_owned()).collect::<Vec<_>>()
    };
    // The file with a rank first, the one without last.
    assert_eq!(found("go OR rust", &Scope::default()), ["b.txt", "a.txt"]);
    assert_eq!(found("go rust", &Scope { mode: Mode::Any, ..Scope::default() }), ["b.txt", "a.txt"]);
    assert_eq!(found("go rust", &Scope { partial: true, ..Scope::default() }), ["b.txt", "a.txt"]);
    assert_eq!(found("go rust", &Scope { mode: Mode::Any, sort: Sort::Name, ..Scope::default() }), ["a.txt", "b.txt"]);
    // The other filters still hold, whatever order the values are handed over in.
    let folder = docs.join("none").to_string_lossy().into_owned();
    assert!(found("go rust", &Scope { mode: Mode::Any, folder: Some(&folder), ..Scope::default() }).is_empty());
    assert_eq!(found("go OR rust type:text", &Scope::default()).len(), 2);
}

#[test]
fn looking_for_secrets_survives_letters_that_change_length() {
    for text in ["İİİ password", "İİİİ password = é", "İ passwordé"] {
        assert!(!query::contains_secret(text), "{text}");
    }
    for text in ["password = supersecret", "İ password=é12345", "İİİİİİ password = supersecret", "\u{212A}\u{212A} Password: supersecret"] {
        assert!(query::contains_secret(text), "{text}");
    }
}

#[test]
fn enormous_size_and_page_limits_match_nothing() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("a.txt"), "small").unwrap();
    refresh(&mut index);
    for limit in ["size:>9999999999gb", "size:>18446744073709551615", "pages:>18446744073709551615"] {
        assert!(names(&index, limit).is_empty(), "{limit}");
    }
    assert_eq!(names(&index, "size:<9999999999gb"), ["a.txt"]);
    // Too large to hold at all, so it is ignored like any limit that cannot be read.
    assert_eq!(names(&index, "size:>999999999999gb"), ["a.txt"]);
}

#[test]
fn web_page_emails_keep_only_their_readable_text() {
    let (_tmp, docs, mut index) = setup();
    let mail = "Subject: Bill\r\nContent-Type: text/html\r\n\r\n<STYLE type=\"a\">body{color:red}</Style><!-- hidden > note --><script>if (a<b) { track(); }</script><p>Invoice&nbsp;42 &amp; 3 < 5</p><styled>kept</styled>";
    fs::write(docs.join("m.eml"), mail).unwrap();
    fs::write(docs.join("open.eml"), "Subject: Cut\nContent-Type: text/html\n\n<p>start</p><style>never closed").unwrap();
    refresh(&mut index);
    let body = |name: &str| index.file(index.search(name, 1).unwrap()[0].id).unwrap().body;
    let words = body("m.eml").split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(words, "Subject: Bill Invoice 42 & 3 < 5 kept");
    assert!(body("open.eml").contains("start") && !body("open.eml").contains("never"));
}

#[cfg(unix)]
#[test]
fn a_program_that_hangs_is_stopped_with_its_file() {
    use std::process::Command;
    let mut late = Vec::new();
    let started = Instant::now();
    let hung = run_within(Duration::from_millis(200), &mut late, |cancel| {
        ocr::set_cancel(Some(cancel));
        extract::run(Command::new("sleep").arg("60"), "no sleep").is_err()
    });
    assert!(hung.is_none());
    wait_for_late(&mut late, Duration::from_secs(5));
    assert!(late.is_empty() && started.elapsed() < Duration::from_secs(5), "the next file must not wait for it");
    // One that writes more than a pipe holds, on both sides, is read to the end.
    let much = "head -c 300000 /dev/zero; head -c 300000 /dev/zero >&2; exit 3";
    let output = extract::run(Command::new("sh").args(["-c", much]), "no sh").unwrap();
    assert_eq!((output.stdout.len(), output.stderr.len(), output.status.code()), (300000, 300000, Some(3)));
    assert!(extract::run(&mut Command::new("no-such-program-here"), "not installed").unwrap_err().to_string().contains("not installed"));
}

#[test]
fn removing_many_files_at_once_counts_every_one() {
    let (tmp, docs, mut index) = setup();
    fs::create_dir(docs.join("big")).unwrap();
    fs::write(docs.join("stay.txt"), "kettle").unwrap();
    for i in 0..1100 {
        fs::write(docs.join(format!("big/{i}.txt")), "kettle").unwrap();
    }
    refresh(&mut index);
    let removed = |index: &Index| index.setting(TIDY_COUNT).unwrap().unwrap();
    let other = Index::open(&tmp.path().join("db/index.db")).unwrap();
    let version = other.data_version().unwrap();
    assert_eq!(other.data_version().unwrap(), version, "nothing was saved in between");
    index.set_excluded(&docs.join("big").to_string_lossy(), true).unwrap();
    assert_ne!(other.data_version().unwrap(), version, "another connection sees that something changed");
    assert_eq!((names(&index, "kettle"), removed(&index)), (vec!["stay.txt".to_owned()], "1100".to_owned()));

    // Files that are gone from the disk, and a folder that is no longer indexed.
    fs::write(docs.join("next.txt"), "kettle").unwrap();
    refresh(&mut index);
    let ids: Vec<i64> = index.search("kettle", 5).unwrap().iter().map(|h| h.id).collect();
    let paths = index.paths(&[ids[1], 987654, ids[0]]).unwrap();
    assert_eq!(paths, [index.file(ids[1]).unwrap().path, index.file(ids[0]).unwrap().path], "in the order asked for");
    fs::remove_file(docs.join("next.txt")).unwrap();
    assert_eq!(refresh(&mut index).removed, 1);
    index.remove_root(&docs.canonicalize().unwrap().to_string_lossy()).unwrap();
    assert_eq!((index.count().unwrap(), removed(&index)), (0, "1102".to_owned()));
}

#[test]
fn blank_pictures_only_fold_together_by_their_words() {
    let look = |rgb: [u8; 3], text: &str| {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(120, 90, image::Rgb(rgb)).write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
        Look::new(out.get_ref(), &format!("name.png\n{text}")).unwrap()
    };
    let (black, yellow) = ([0, 0, 0], [255, 200, 20]);
    assert!(!look(black, "").matches(&look(yellow, "")));
    assert!(look(black, "page not found").matches(&look(black, "page not found")));
    assert!(!look(black, "").nearly(&look(yellow, "")));
}

#[test]
fn a_bare_search_finds_the_same_files_without_their_small_pictures() {
    let (_tmp, _docs, index) = setup();
    index.db.execute("INSERT INTO files (id, path, kind, mtime, size, failed, pages, thumb) VALUES (1, '/a.png', 'image', 1, 1, 0, '[]', x'01')", []).unwrap();
    index.db.execute("INSERT INTO texts (rowid, body) VALUES (1, 'a.png' || char(10) || 'kettle')", []).unwrap();
    let thumb = |bare| index.search_in("kettle", &Scope { bare, ..Scope::default() }, 5).unwrap()[0].thumb.clone();
    assert_eq!((thumb(false), thumb(true)), (Some(vec![1]), None));
}

/// File names of a search's results, in the order given.
fn ordered(index: &Index, query: &str, scope: &Scope, limit: usize) -> Vec<String> {
    index.search_in(query, scope, limit).unwrap().iter().map(|h| h.path.rsplit('/').next().unwrap().to_owned()).collect()
}

fn falls(hits: &[Hit]) -> bool {
    hits.windows(2).all(|w| w[0].score >= w[1].score)
}

/// Puts a file straight into the index, changed `days` ago.
fn put(index: &Index, name: &str, text: &str, days: i64) {
    let now = std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
    index
        .db
        .execute(
            "INSERT INTO files (path, kind, mtime, size, failed, pages) VALUES (?1, 'text', ?2, 1, 0, '[]')",
            params![format!("/made-up/{name}"), (now - days * 86_400) * 1_000_000_000],
        )
        .unwrap();
    index.db.execute("INSERT INTO texts (rowid, body) VALUES (?1, ?2)", params![index.db.last_insert_rowid(), format!("{name}\n{text}")]).unwrap();
}

#[test]
fn a_file_named_after_the_words_comes_before_one_that_only_mentions_them() {
    let (_tmp, _docs, index) = setup();
    let boilerplate = "Bring your passport. The passport office checks every passport.\n".repeat(2);
    put(&index, "rules.pdf", &format!("{}{boilerplate}", "Terms and conditions of travel.\n".repeat(2000)), 1);
    put(&index, "leaflet.txt", &boilerplate, 1);
    put(&index, "passport.jpg", "", 900);
    put(&index, "IMG_passport2.jpg", "", 900);
    let found = ordered(&index, "passport", &Scope::default(), 10);
    assert_eq!(found[..2], ["passport.jpg", "IMG_passport2.jpg"], "{found:?}");
}

#[test]
fn whole_words_come_before_pieces_of_words() {
    let (_tmp, _docs, index) = setup();
    put(&index, "report.txt", &"The department reports every quarter to the department.\n".repeat(20), 1);
    put(&index, "painter.txt", "An artist lives here.", 1);
    put(&index, "note.txt", "We went to see the art, and then had lunch with everyone else who came along.", 300);
    let found = ordered(&index, "art", &Scope::default(), 10);
    assert_eq!(found, ["note.txt", "painter.txt", "report.txt"]);
    let hits = index.search("art", 10).unwrap();
    let score: Vec<u8> = hits.iter().map(|h| h.score.unwrap()).collect();
    assert!(score[0] == 100 && score[1] < 70 && score[2] < 40 && falls(&hits), "{score:?}");
    // With no whole word anywhere, the best piece of a word is still the best result.
    assert_eq!(index.search("depart", 10).unwrap()[0].score, Some(100));
}

#[test]
fn words_have_edges_in_names_and_in_writing_without_spaces() {
    assert_eq!([grade("my_art-2.txt", "art"), grade("the arts.", "art"), grade("artful", "art"), grade("part", "art")], [3, 3, 2, 1]);
    assert_eq!([grade("résumé, updated", "résumé"), grade("présumé", "résumé"), grade("东京地图", "地图"), grade("use c++.", "c++")], [3, 1, 3, 3]);
}

#[test]
fn this_months_bill_comes_before_older_ones_and_good_matches_stay_strong() {
    let (_tmp, _docs, index) = setup();
    for month in (0..24).rev() {
        // Older bills have a little less text, which bm25 alone would prefer.
        put(&index, &format!("scan-{month}.txt"), &format!("Electricity bill. Amount due.{}", " reading".repeat(30 - month)), month as i64 * 30);
    }
    let hits = index.search("electricity bill", 50).unwrap();
    let found: Vec<&str> = hits.iter().map(|h| h.path.rsplit('/').next().unwrap()).collect();
    assert_eq!(found[..3], ["scan-0.txt", "scan-1.txt", "scan-2.txt"]);
    assert!(hits.iter().all(|h| h.score.unwrap() >= 70) && falls(&hits));

    // A new file with the words only inside others does not pass an old one that really has them.
    put(&index, "new.txt", "electricitybills billing", 0);
    assert_eq!(ordered(&index, "electricity bill", &Scope::default(), 50)[24], "new.txt");
}

#[test]
fn loading_more_only_adds_to_the_end() {
    let (_tmp, _docs, index) = setup();
    index.db.execute_batch("BEGIN").unwrap();
    for i in 0..1500i64 {
        let text = match i % 5 {
            0 => "invoice for a kettle",
            1 => "invoices and more invoices",
            2 => "proforma-less preinvoiced goods",
            3 => "a kettle on its own",
            _ => "a receipt, nothing else",
        };
        let name = if i % 301 == 0 { format!("invoice-{i}.txt") } else { format!("{i}.txt") };
        put(&index, &name, &format!("{text}{}", " filler".repeat((i % 7) as usize)), i % 400);
    }
    // Old, long and far down by bm25, but it has the word on its own.
    put(&index, "buried.txt", &format!("zzinvoicezz {} the invoice.", "word ".repeat(3000)), 2000);
    index.db.execute_batch("COMMIT").unwrap();

    let plain = Scope::default();
    let scopes = [
        ("invoice", &plain),
        ("invoice kettle", &Scope { partial: true, ..Scope::default() }),
        ("invoice OR kettle", &plain),
        ("invoice kettle", &Scope { partial: true, sort: Sort::Newest, ..Scope::default() }),
        ("invoice", &Scope { group: true, ..Scope::default() }),
    ];
    for (query, scope) in scopes {
        let all = ordered(&index, query, scope, usize::MAX);
        for limit in [3, 120, 240, 1200] {
            assert_eq!(ordered(&index, query, scope, limit), all[..limit.min(all.len())], "{query} {limit}");
        }
        let hits = index.search_in(query, scope, usize::MAX).unwrap();
        assert_eq!(hits.iter().map(|h| h.id).collect::<HashSet<_>>().len(), hits.len());
        assert!(scope.sort != Sort::Best || falls(&hits), "{query}");
    }
    assert!(ordered(&index, "invoice", &plain, 1000).contains(&"buried.txt".to_owned()));
    // Related words, when there is little else.
    put(&index, "only.txt", "one warranty", 3);
    put(&index, "other.txt", "a guarantee", 3);
    let hits = index.search("warranty", 120).unwrap();
    assert_eq!(hits.len(), 2);
    assert!(hits[1].via.is_some() && falls(&hits));
}

#[test]
fn merged_percentages_never_rise_and_pictures_do_not_push_text_down() {
    let hit = |id: i64, score: u8| Hit {
        id,
        path: String::new(),
        kind: "image".to_owned(),
        modified: 0,
        snippet: String::new(),
        terms: Vec::new(),
        via: None,
        sense: false,
        similar: 0,
        score: Some(score),
        counts: Vec::new(),
        matched: 1,
        total: 1,
        look: None,
        thumb: None,
    };
    let shown = |hits: &[Hit]| hits.iter().map(|h| (h.id, h.score.unwrap())).collect::<Vec<_>>();
    let text = vec![hit(1, 100), hit(2, 90), hit(3, 75), hit(4, 40)];
    let pictures = vec![hit(10, 55), hit(11, 52), hit(4, 80)];
    assert_eq!(shown(&fuse(vec![text, pictures])), [(4, 80), (1, 80), (2, 80), (3, 75), (10, 55), (11, 52)]);
    let merged = fuse(vec![vec![hit(1, 100), hit(2, 90)], vec![hit(10, 55), hit(11, 99)]]);
    assert_eq!(shown(&merged), [(1, 100), (2, 90), (11, 90), (10, 55)]);
    // Pictures alone keep the model's own scores.
    assert_eq!(shown(&fuse(vec![Vec::new(), vec![hit(10, 62), hit(11, 51)]])), [(10, 62), (11, 51)]);
    // A picture far down the text list sits in the same place however much of that list was loaded.
    let pictures = || vec![hit(500, 90)];
    let order = |texts: i64| fuse(vec![(0..texts).map(|i| hit(i, 80)).collect(), pictures()]).iter().map(|h| h.id).take(150).collect::<Vec<_>>();
    assert_eq!(order(150), order(600));
}

fn id_of(index: &Index, name: &str) -> i64 {
    index.search("", 50).unwrap().iter().find(|h| h.path.ends_with(name)).unwrap().id
}

/// A window can still hold the number of a file that is gone, so no other file may get it.
#[test]
fn a_file_number_is_never_given_to_another_file() {
    let (tmp, docs, mut index) = setup();
    fs::write(docs.join("a.txt"), "first").unwrap();
    refresh(&mut index);
    fs::write(docs.join("b.txt"), "second").unwrap();
    refresh(&mut index);
    let b = id_of(&index, "b.txt");

    // The newest file is replaced by another one, and nothing but the index itself is kept.
    fs::remove_file(docs.join("b.txt")).unwrap();
    drop(index);
    let mut index = Index::open(&tmp.path().join("db/index.db")).unwrap();
    refresh(&mut index);
    fs::write(docs.join("c.txt"), "third").unwrap();
    refresh(&mut index);
    let c = id_of(&index, "c.txt");
    assert!(c > b, "{c} was given out again after {b}");
    assert!(index.file(b).is_err());

    // A changed file keeps its number.
    fs::write(docs.join("c.txt"), "third, written again and longer").unwrap();
    refresh(&mut index);
    assert_eq!(id_of(&index, "c.txt"), c);

    // Emptying and tidying the index does not start the numbers again.
    index.clear().unwrap();
    index.shrink(true, None).unwrap();
    refresh(&mut index);
    assert!(id_of(&index, "a.txt") > c && id_of(&index, "c.txt") > c);
}

/// An index from before the highest number was kept, emptied or cleaned as the very first thing.
#[test]
fn an_older_index_does_not_give_numbers_out_again() {
    for emptied in [true, false] {
        let (_tmp, docs, mut index) = setup();
        fs::write(docs.join("a.txt"), "first").unwrap();
        refresh(&mut index);
        let a = id_of(&index, "a.txt");
        index.db.execute("DELETE FROM settings WHERE key = 'last_file_id'", []).unwrap();
        if emptied {
            index.clear().unwrap();
        } else {
            index.forget(a).unwrap();
        }
        refresh(&mut index);
        assert!(id_of(&index, "a.txt") > a, "emptied: {emptied}");
    }
}

#[test]
fn two_connections_do_not_give_out_the_same_number() {
    let (tmp, docs, mut index) = setup();
    fs::write(docs.join("a.txt"), "first").unwrap();
    refresh(&mut index);
    let a = id_of(&index, "a.txt");
    let mut other = Index::open(&tmp.path().join("db/index.db")).unwrap();
    other.forget(a).unwrap();
    fs::remove_file(docs.join("a.txt")).unwrap();
    fs::write(docs.join("b.txt"), "second").unwrap();
    refresh(&mut index);
    assert!(id_of(&index, "b.txt") > a);
}

#[test]
fn replaced_files_are_noticed_when_the_total_stays_the_same() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("a.txt"), "first").unwrap();
    refresh(&mut index);
    let mut last = index.revision().unwrap();
    let mut changed = |index: &Index| std::mem::replace(&mut last, index.revision().unwrap()) != index.revision().unwrap();

    refresh(&mut index);
    assert!(!changed(&index), "nothing happened");
    fs::remove_file(docs.join("a.txt")).unwrap();
    fs::write(docs.join("b.txt"), "second").unwrap();
    refresh(&mut index);
    assert_eq!(index.count().unwrap(), 1);
    assert!(changed(&index), "replaced");
    fs::write(docs.join("b.txt"), "second, longer").unwrap();
    refresh(&mut index);
    assert!(changed(&index), "written again");
    // Reading everything again with the same outcome shows nothing new.
    index.reread_all().unwrap();
    refresh(&mut index);
    assert!(!changed(&index), "read again");
    index.clear().unwrap();
    assert!(changed(&index), "emptied");
}

fn refresh_paths(index: &mut Index, paths: &[PathBuf]) -> IndexReport {
    index.refresh_paths(paths, None, &mut |_, _, _, _| true).unwrap()
}

#[test]
fn a_limited_look_follows_new_changed_removed_and_renamed_files() {
    let (_tmp, docs, mut index) = setup();
    let docs = docs.canonicalize().unwrap();
    fs::create_dir(docs.join("sub")).unwrap();
    fs::create_dir(docs.join("sub-2")).unwrap();
    fs::write(docs.join("old.txt"), "apple\n").unwrap();
    fs::write(docs.join("gone.txt"), "banana\n").unwrap();
    fs::write(docs.join("sub/in.txt"), "cherry\n").unwrap();
    fs::write(docs.join("sub-2/beside.txt"), "damson\n").unwrap();
    refresh(&mut index);

    fs::write(docs.join("new.txt"), "elder\n").unwrap();
    fs::write(docs.join("unseen.txt"), "fig\n").unwrap();
    fs::write(docs.join("old.txt"), "grape and more\n").unwrap();
    fs::remove_file(docs.join("gone.txt")).unwrap();
    // Changes nobody told about stay as they were, including a removal.
    fs::remove_file(docs.join("sub-2/beside.txt")).unwrap();
    let report = refresh_paths(&mut index, &[docs.join("new.txt"), docs.join("old.txt"), docs.join("gone.txt")]);
    assert_eq!((report.added, report.updated, report.removed, report.unchanged), (1, 1, 1, 0));
    assert_eq!(names(&index, "elder"), ["new.txt"]);
    assert_eq!(names(&index, "grape"), ["old.txt"]);
    assert!(names(&index, "banana").is_empty());
    assert!(names(&index, "fig").is_empty());
    assert_eq!(names(&index, "damson"), ["beside.txt"]);

    fs::rename(docs.join("new.txt"), docs.join("renamed.txt")).unwrap();
    refresh_paths(&mut index, &[docs.join("new.txt"), docs.join("renamed.txt")]);
    assert_eq!(names(&index, "elder"), ["renamed.txt"]);

    // A whole folder that is gone takes its files along, but not those of a folder with a similar name.
    fs::remove_dir_all(docs.join("sub")).unwrap();
    assert_eq!(refresh_paths(&mut index, &[docs.join("sub")]).removed, 1);
    assert_eq!(names(&index, "damson"), ["beside.txt"]);

    // A folder is walked.
    fs::create_dir_all(docs.join("moved/deep")).unwrap();
    fs::write(docs.join("moved/deep/kiwi.txt"), "kiwi\n").unwrap();
    assert_eq!(refresh_paths(&mut index, &[docs.join("moved")]).added, 1);
}

#[test]
fn a_limited_look_keeps_to_the_same_rules() {
    let (tmp, docs, mut index) = setup();
    let docs = docs.canonicalize().unwrap();
    let outside = tmp.path().canonicalize().unwrap().join("outside.txt");
    fs::write(&outside, "mango\n").unwrap();
    for dir in [".hidden", "node_modules", "code", "private"] {
        fs::create_dir(docs.join(dir)).unwrap();
        fs::write(docs.join(dir).join("note.txt"), "mango\n").unwrap();
    }
    fs::write(docs.join("code/Cargo.toml"), "").unwrap();
    fs::write(docs.join("code/main.rs"), "").unwrap();
    fs::write(docs.join(".secret.txt"), "mango\n").unwrap();
    index.set_excluded(docs.join("private").to_str().unwrap(), true).unwrap();
    refresh(&mut index);
    let skipped = index.skipped_project_paths().unwrap();

    let paths: Vec<PathBuf> = [".hidden/note.txt", "node_modules/note.txt", "code/note.txt", "private/note.txt", "private", ".secret.txt"]
        .iter()
        .map(|p| docs.join(p))
        .chain([outside])
        .collect();
    assert_eq!(refresh_paths(&mut index, &paths).added, 0);
    assert!(names(&index, "mango").is_empty());
    // The list of skipped projects is not replaced by what a limited look saw.
    fs::write(docs.join("a.txt"), "x\n").unwrap();
    refresh_paths(&mut index, &[docs.join("a.txt")]);
    assert_eq!(index.skipped_project_paths().unwrap(), skipped);
}

#[cfg(unix)]
#[test]
fn a_limited_look_leaves_linked_folders_to_a_full_one() {
    let (tmp, docs, mut index) = setup();
    let docs = docs.canonicalize().unwrap();
    let outside = tmp.path().canonicalize().unwrap().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("a.txt"), "plum\n").unwrap();
    fs::create_dir(docs.join("folder")).unwrap();
    std::os::unix::fs::symlink(&outside, docs.join("folder/link")).unwrap();
    refresh(&mut index);
    assert_eq!(names(&index, "plum"), ["a.txt"]);

    fs::write(outside.join("b.txt"), "quince\n").unwrap();
    for path in ["folder/link/b.txt", "folder"] {
        let report = refresh_paths(&mut index, &[docs.join(path)]);
        assert!(report.look_again, "{path}");
        assert_eq!((report.added, report.removed), (0, 0), "{path}");
    }
    assert_eq!(names(&index, "plum"), ["a.txt"]);

    // A removed link takes its files along at once.
    fs::remove_file(docs.join("folder/link")).unwrap();
    assert_eq!(refresh_paths(&mut index, &[docs.join("folder/link")]).removed, 1);
}

#[test]
fn an_index_at_version_2_is_brought_up_to_date_and_keeps_its_rows() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("index.db");
    // An old one: marked as version 2, without the `hash` column, the other tables or the triggers.
    let old = rusqlite::Connection::open(&path).unwrap();
    old.execute_batch(&format!(
        "CREATE TABLE roots (path TEXT PRIMARY KEY);
         CREATE TABLE files (id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, kind TEXT NOT NULL,
             mtime INTEGER NOT NULL, size INTEGER NOT NULL, failed INTEGER NOT NULL, pages TEXT NOT NULL, thumb BLOB);
         {TEXTS};
         CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         INSERT INTO files (id, path, kind, mtime, size, failed, pages) VALUES (7, '/x/note.txt', 'text', 1, 2, 0, '[]');
         INSERT INTO texts (rowid, body) VALUES (7, 'note.txt\nquarterly figures');
         PRAGMA user_version = 2;"
    ))
    .unwrap();
    drop(old);
    let index = Index::open(&path).unwrap();
    let version: i64 = index.db.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    let columns: i64 = index.db.query_row("SELECT count(*) FROM pragma_table_info('files') WHERE name = 'hash'", [], |r| r.get(0)).unwrap();
    assert_eq!(columns, 1);
    assert_eq!(index.search("quarterly", 10).unwrap()[0].id, 7);
}

#[test]
fn opening_a_ready_index_runs_no_setup() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("index.db");
    let index = Index::open(&path).unwrap();
    // Any setup statement would bring this table back.
    index.db.execute_batch("DROP TABLE saved").unwrap();
    drop(index);
    let index = Index::open(&path).unwrap();
    let there: i64 = index.db.query_row("SELECT count(*) FROM sqlite_master WHERE name = 'saved'", [], |r| r.get(0)).unwrap();
    assert_eq!(there, 0);
}

#[test]
fn an_older_index_can_be_opened_by_several_at_once() {
    let tmp = tempfile::tempdir().unwrap();
    for round in 0..20 {
        let path = tmp.path().join(format!("{round}.db"));
        let index = Index::open(&path).unwrap();
        index.db.execute_batch("ALTER TABLE files DROP COLUMN hash; PRAGMA user_version = 2").unwrap();
        drop(index);
        let open: Vec<_> = (0..4).map(|_| { let path = path.clone(); std::thread::spawn(move || Index::open(&path).map(|_| ())) }).collect();
        for one in open {
            one.join().unwrap().unwrap();
        }
    }
}

#[test]
fn ordinary_words_are_not_read_as_amounts_or_references() {
    let of = |text: &str, kind: &str| -> Vec<String> { info::find(text).into_iter().filter(|f| f.kind == kind).map(|f| f.value).collect() };
    assert_eq!(of("open for hours 7 to 9, members 12, offers 50", "amount"), Vec::<String>::new());
    assert_eq!(of("Rs 7, rs.500, INR1,200 and US$5", "amount"), ["Rs 7", "rs.500", "INR1,200", "$5"]);
    for text in ["refund12345 was sent", "reorder567890", "ordered123456", "tickets-2024-final", "references 2024"] {
        assert_eq!(of(text, "reference"), Vec::<String>::new(), "{text}");
    }
    for text in ["ref AB12345", "Ref#AB12345", "Ref: AB12345", "order id AB12345", "OrderID: AB12345", "Order no. AB12345", "order number AB12345"] {
        assert_eq!(of(text, "reference"), ["AB12345"], "{text}");
    }
    assert_eq!(of("PNR4521367890 and Invoice No.20261234", "reference"), ["4521367890", "20261234"]);
    assert!(!category::Category::Receipt.fits("name\ninvoice total paid, hours 7"));
}

#[test]
fn the_timeline_counts_by_local_month_like_the_date_filter() {
    if !in_zone("Asia/Kolkata", "tests::the_timeline_counts_by_local_month_like_the_date_filter") {
        return;
    }
    let (_tmp, docs, mut index) = setup();
    // 20:00 UTC on 31 March is already 1 April in India; 12:00 is not.
    for (name, seconds) in [("late.txt", 1_774_987_200), ("noon.txt", 1_774_958_400)] {
        let file = docs.join(name);
        fs::write(&file, "kettle").unwrap();
        let when = std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
        fs::File::options().write(true).open(&file).unwrap().set_modified(when).unwrap();
    }
    refresh(&mut index);
    let months = index.timeline(12).unwrap();
    assert_eq!(months, [("2026-04".to_owned(), 1), ("2026-03".to_owned(), 1)]);
    for (month, count) in months {
        assert_eq!(names(&index, &format!("date:{month}")).len(), count, "{month}");
    }
}

/// The names a search in a scope finds, in alphabetical order.
fn found_in(index: &Index, input: &str, scope: &Scope) -> Vec<String> {
    let mut names: Vec<String> =
        index.search_in(input, scope, 50).unwrap().iter().map(|h| h.path.rsplit('/').next().unwrap().to_owned()).collect();
    names.sort();
    names
}

fn counts(index: &Index, input: &str) -> Vec<(String, usize)> {
    index.word_counts(input, &Scope::default()).unwrap().into_iter().map(|c| (c.word, c.files)).collect()
}

#[test]
fn a_phrase_is_found_across_a_line_end_and_several_spaces() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("wrapped.txt"), "intro\nthe quick\r\n  brown fox to\nbe seen\n").unwrap();
    fs::write(docs.join("spaced.txt"), "a quick  \t brown cow\n").unwrap();
    fs::write(docs.join("apart.txt"), "quick red then brown, to see or not to really be\nzebra\n").unwrap();
    refresh(&mut index);
    let plain = Scope::default();
    let both = ["spaced.txt", "wrapped.txt"];

    assert_eq!(found_in(&index, "\"quick brown\"", &plain), both);
    assert_eq!(found_in(&index, "quick brown", &Scope { mode: Mode::Phrase, ..Scope::default() }), both);
    assert_eq!(found_in(&index, "\"quick brown\" OR zebra", &plain), ["apart.txt", "spaced.txt", "wrapped.txt"]);
    assert_eq!(found_in(&index, "quick -\"quick brown\"", &plain), ["apart.txt"]);
    // No word of it is long enough for the search index.
    assert_eq!(found_in(&index, "\"to be\"", &plain), ["wrapped.txt"]);
    assert_eq!(found_in(&index, "\"to be\" OR zebra", &plain), ["apart.txt", "wrapped.txt"]);
    assert_eq!(counts(&index, "\"quick brown\" \"to be\""), [("quick brown".to_owned(), 2), ("to be".to_owned(), 1)]);

    let hits = index.search("\"quick brown\"", 10).unwrap();
    for hit in &hits {
        assert_eq!(hit.counts, [("quick brown".to_owned(), 1)]);
        assert!(hit.snippet.contains("quick brown"), "{}", hit.snippet);
    }
    let body = "intro\nthe quick\n  brown fox";
    assert_eq!(first_line(body, &["quick brown".to_owned()]), Some(1));
    assert_eq!(first_line(body, &["fox".to_owned()]), Some(2));
    assert_eq!(first_line(body, &["cow".to_owned()]), None);
}

#[test]
fn a_phrase_over_two_lines_of_a_page_marks_both_parts() {
    let line = |text: &str, y: f32| TextLine { text: text.to_owned(), x0: 0.1, y0: y, x1: 0.9, y1: y + 0.05 };
    let lines = [line("see the Quick", 0.1), line("brown  fox, quick   brown", 0.2)];
    let found = marks(&lines, &["quick brown".to_owned(), "fox".to_owned()]);
    let at: Vec<(usize, f32)> = found.iter().map(|m| (m.term, m.y)).collect();
    assert_eq!(at, [(0, 0.1), (1, 0.2), (0, 0.2), (0, 0.2)]);
    assert!(found[0].x > 0.4 && (found[0].x + found[0].w - 0.9).abs() < 0.001, "the end of the first line");
    assert!((found[2].x - 0.1).abs() < 0.001 && found[2].w < 0.4, "the start of the second");
    assert!((found[3].x + found[3].w - 0.9).abs() < 0.001, "to the end of the words that are spaced apart");
}

#[test]
fn a_phrase_broken_over_lines_still_ranks_as_whole_words() {
    let (_tmp, docs, mut index) = setup();
    // More files than are read before putting them in order, all with the phrase inside longer words only.
    for i in 0..1100 {
        fs::write(docs.join(format!("{i}.txt")), "superquick brownish").unwrap();
    }
    // Long, so that the search index alone would put it last.
    let text = format!("{}the quick\nbrown fox\n", "filler words here ".repeat(400));
    fs::write(docs.join("wanted.txt"), text).unwrap();
    refresh(&mut index);
    let hits = index.search("\"quick brown\"", 5).unwrap();
    assert!(hits[0].path.ends_with("wanted.txt"), "{}", hits[0].path);
    assert_eq!(hits[0].score, Some(100));
    assert!(hits[1].score.is_some_and(|s| s < 70), "{:?}", hits[1].score);
}

#[test]
fn folders_and_short_words_ignore_the_case_of_accented_letters() {
    let (_tmp, docs, mut index) = setup();
    for folder in ["École [2024]", "ΟΔΟΣ"] {
        fs::create_dir(docs.join(folder)).unwrap();
    }
    fs::write(docs.join("École [2024]/a.txt"), "ÖL und Éa, kettle").unwrap();
    fs::write(docs.join("ΟΔΟΣ/b.txt"), "nothing here").unwrap();
    refresh(&mut index);
    let plain = Scope::default();

    for query in ["in:École", "in:école", "in:ÉCOLE", "in:\"école [2024]\"", "öl", "ÖL", "éa", "éa kettle", "\"éa\""] {
        assert_eq!(found_in(&index, query, &plain), ["a.txt"], "{query}");
    }
    assert_eq!(found_in(&index, "in:οδος", &plain), ["b.txt"]);
    assert!(found_in(&index, "in:\"école [2025]\"", &plain).is_empty());
    // With a longer word beside it, a file may have only the short one.
    let any = Scope { mode: Mode::Any, ..Scope::default() };
    assert_eq!(found_in(&index, "öl nothing", &any), ["a.txt", "b.txt"]);
    assert_eq!(counts(&index, "öl éa"), [("öl".to_owned(), 1), ("éa".to_owned(), 1)]);
    // The number on a folder's button is what clicking it finds.
    for (name, count) in index.albums(8, 1).unwrap() {
        assert_eq!(found_in(&index, &format!("in:\"{name}\""), &plain).len(), count, "{name}");
        assert_eq!(count, 1, "{name}");
    }
}

#[test]
fn word_counts_leave_out_what_the_search_leaves_out() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("link.txt"), "kettle at Https://example.com from me@example.com").unwrap();
    fs::write(docs.join("secret.txt"), "kettle password: hunter2x").unwrap();
    fs::write(docs.join("draft.txt"), "kettle draft, not\nfinal").unwrap();
    fs::write(docs.join("qr.txt"), "kettle\nQR code: abc").unwrap();
    // A receipt only by the words in it: one has too few of them.
    fs::write(docs.join("bill.pdf"), tiny_pdf("kettle tax invoice number 4 amount paid Rs 900")).unwrap();
    fs::write(docs.join("talk.pdf"), tiny_pdf("kettle and a bill of rights")).unwrap();
    refresh(&mut index);

    for (query, files) in [
        ("kettle", 6),
        ("kettle -draft", 5),
        ("kettle -DRAFT -secret", 4),
        ("kettle -qr", 5),
        ("kettle -\"not final\"", 5),
        ("kettle has:link", 1),
        ("kettle has:email", 1),
        ("kettle has:secret", 1),
        ("kettle has:qr", 1),
        ("kettle is:receipt", 1),
    ] {
        assert_eq!(counts(&index, query), [("kettle".to_owned(), files)], "{query}");
        assert_eq!(index.search(query, 50).unwrap().len(), files, "{query}");
    }
}

#[test]
fn a_file_that_becomes_a_folder_and_the_reverse_leave_nothing_behind() {
    for limited in [false, true] {
        let (_tmp, docs, mut index) = setup();
        let docs = docs.canonicalize().unwrap();
        fs::write(docs.join("other.txt"), "beside\n").unwrap();
        fs::write(docs.join("note.txt"), "gannet\n").unwrap();
        fs::create_dir(docs.join("thing.md")).unwrap();
        fs::write(docs.join("thing.md/inner.txt"), "puffin\n").unwrap();
        refresh(&mut index);
        fs::remove_file(docs.join("note.txt")).unwrap();
        fs::create_dir(docs.join("note.txt")).unwrap();
        fs::write(docs.join("note.txt/child.txt"), "fulmar\n").unwrap();
        fs::remove_dir_all(docs.join("thing.md")).unwrap();
        fs::write(docs.join("thing.md"), "razorbill\n").unwrap();
        if limited {
            refresh_paths(&mut index, &[docs.join("note.txt"), docs.join("thing.md")]);
        } else {
            refresh(&mut index);
        }
        assert!(names(&index, "gannet").is_empty() && names(&index, "puffin").is_empty(), "limited: {limited}");
        assert_eq!(names(&index, "fulmar"), ["child.txt"]);
        assert_eq!(names(&index, "razorbill"), ["thing.md"]);
    }
}

#[test]
fn a_nul_character_in_a_search_is_a_space() {
    let (_tmp, docs, mut index) = setup();
    fs::write(docs.join("a.txt"), "red gannet\n").unwrap();
    refresh(&mut index);
    assert_eq!(names(&index, "red\0gannet"), ["a.txt"]);
    assert_eq!(index.word_counts("gannet\0", &Scope::default()).unwrap()[0].files, 1);
}
