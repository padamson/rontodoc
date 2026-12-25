// Every `tests/*.rs` file compiles and links as its own test binary
// against the debug lib; folding the codegen and dogfood suites in as
// submodules keeps this to one integration binary (plus the
// browser-dependent `e2e`), so an edit-test cycle pays one link, not
// three.
mod dogfood;
mod migrate;
mod rust_writer;
mod version;

#[path = "../common/mod.rs"]
mod common;
use common::{generate_site, git};

use std::fs;
use std::path::Path;
use std::process::Command;

/// The exit status of a check that ran and found something: drift,
/// instance-data violations, or what `--strict` refuses.
const FOUND: Option<i32> = Some(1);
/// The exit status of a command that could not run.
const COULD_NOT_RUN: Option<i32> = Some(2);

/// Write a `panschema-publish.toml` + main schema file into `pkg_dir`.
/// The one spelling of `panschema-publish.toml` every package fixture
/// uses; a format change edits this and reaches them all.
fn publish_toml(name: &str, version: &str, main_filename: &str) -> String {
    format!(
        r#"[schema]
name = "{name}"
version = "{version}"
linkml = "1.7.0"

[files]
main = "{main_filename}"
"#
    )
}

/// Mirrors the unified package shape: every path source is a directory
/// containing a publish file + the main file.
fn write_pkg(pkg_dir: &Path, name: &str, version: &str, main_filename: &str, schema_body: &str) {
    fs::create_dir_all(pkg_dir).expect("mkdir pkg");
    fs::write(
        pkg_dir.join("panschema-publish.toml"),
        publish_toml(name, version, main_filename),
    )
    .expect("write publish toml");
    fs::write(pkg_dir.join(main_filename), schema_body).expect("write schema body");
}

/// Convenience: write a package whose main file is a copy of the static
/// `sample_schema.yaml` fixture. Returns the absolute `pkg_dir` path.
fn write_sample_pkg(parent: &Path, dirname: &str) -> std::path::PathBuf {
    let pkg = parent.join(dirname);
    write_pkg(
        &pkg,
        "sample_schema",
        "1.0.0",
        "sample_schema.yaml",
        &fs::read_to_string("../panschema-model/tests/fixtures/sample_schema.yaml")
            .expect("read sample schema"),
    );
    pkg
}

/// A package that publishes two datasets: one against its own schema, one
/// against a dependency's, at `<parent>/catalog-pkg` — beside the consumer
/// directories, which reference it relatively.
fn write_dataset_pkg(parent: &Path) {
    let pkg = parent.join("catalog-pkg");
    fs::create_dir_all(pkg.join("data")).expect("mkdir pkg/data");
    fs::write(
        pkg.join("panschema-publish.toml"),
        "[schema]\nname = \"catalog\"\nversion = \"1.0.0\"\nlinkml = \"1.7.0\"\n\n         [files]\nmain = \"catalog.yaml\"\n\n         [[instances]]\nname = \"records\"\ndata = \"data/records.yaml\"\n\n         [[instances]]\nname = \"audit\"\ndata = \"data/audit.yaml\"\nschema = \"audit\"\n",
    )
    .expect("write publish toml");
    fs::write(
        pkg.join("catalog.yaml"),
        fs::read_to_string("../panschema-model/tests/fixtures/catalog.yaml")
            .expect("read catalog schema"),
    )
    .expect("write schema");
    fs::write(
        pkg.join("data/records.yaml"),
        fs::read_to_string("../panschema-model/tests/fixtures/catalog_data.yaml")
            .expect("read catalog data"),
    )
    .expect("write data");
    fs::write(
        pkg.join("data/audit.yaml"),
        "wines:\n  - id: auditedPour\n    name: Audited Pour\n",
    )
    .expect("write audit data");
}

fn run_generate_in(dir: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("generate")
        .current_dir(dir)
        .output()
        .expect("run panschema generate")
}

/// A consumer names a dependency's published dataset instead of pathing
/// into it, and gets exactly what the path would have rendered — which is
/// the point: the manifest stops depending on where the package sits.
#[test]
fn a_named_dataset_renders_what_its_path_would_have() {
    let tmp = tempfile::tempdir().expect("tempdir");
    write_dataset_pkg(tmp.path());

    let by_name = tmp.path().join("by-name");
    let by_path = tmp.path().join("by-path");
    for (dir, line) in [
        (&by_name, "datasets = [\"records\"]"),
        (
            &by_path,
            "instances = [\"../catalog-pkg/data/records.yaml\"]",
        ),
    ] {
        fs::create_dir_all(dir).expect("mkdir consumer");
        fs::write(
            dir.join("panschema.toml"),
            format!(
                "[schemas.catalog]\npath = \"../catalog-pkg\"\n\n                 [generate.catalog]\nttl = \"out.ttl\"\n{line}\n"
            ),
        )
        .expect("write manifest");
        let out = run_generate_in(dir);
        assert!(
            out.status.success(),
            "generate failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let named = fs::read_to_string(by_name.join("out.ttl")).expect("read by-name output");
    assert!(
        named.contains("chateauMorgon"),
        "the named dataset's records are in the output"
    );
    assert_eq!(
        named,
        fs::read_to_string(by_path.join("out.ttl")).expect("read by-path output"),
        "naming a dataset renders exactly what its path renders"
    );

    // Both keys on one entry: a consumer's own data beside the package's.
    // HTML, because the single-A-box formats accept exactly one dataset.
    let both = tmp.path().join("both");
    fs::create_dir_all(&both).expect("mkdir consumer");
    fs::write(
        both.join("local.yaml"),
        "wines:\n  - id: localPour\n    name: Local Pour\n",
    )
    .expect("write local data");
    fs::write(
        both.join("panschema.toml"),
        "[schemas.catalog]\npath = \"../catalog-pkg\"\n\n[generate.catalog]\nhtml = \"site\"\n\
         instances = [\"local.yaml\"]\ndatasets = [\"records\"]\n",
    )
    .expect("write manifest");
    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args(["generate", "--no-graph", "--offline"])
        .current_dir(&both)
        .output()
        .expect("run panschema generate");
    assert!(
        out.status.success(),
        "generate failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let page = fs::read_to_string(both.join("site/index.html")).expect("read page");
    assert!(
        page.contains("localPour") && page.contains("chateauMorgon"),
        "a path and a named dataset render together, each selectable on the page"
    );
}

/// A dataset one package publishes against another's schema is named by
/// both — `<dep>:<name>` — and renders under the block for the schema it
/// conforms to, which is how a benchmark written in one schema and shipped
/// with another's ontology reaches its page.
#[test]
fn a_qualified_dataset_renders_under_the_schema_it_conforms_to() {
    let tmp = tempfile::tempdir().expect("tempdir");
    write_dataset_pkg(tmp.path());
    // A second package: the schema the first one's `audit` dataset conforms to.
    let audit = tmp.path().join("audit-pkg");
    fs::create_dir_all(&audit).expect("mkdir audit pkg");
    fs::write(
        audit.join("panschema-publish.toml"),
        "[schema]\nname = \"audit\"\nversion = \"1.0.0\"\nlinkml = \"1.7.0\"\n\n\
         [files]\nmain = \"audit.yaml\"\n",
    )
    .expect("write publish toml");
    fs::write(
        audit.join("audit.yaml"),
        fs::read_to_string("../panschema-model/tests/fixtures/catalog.yaml")
            .expect("read catalog schema"),
    )
    .expect("write schema");

    let consumer = tmp.path().join("consumer");
    fs::create_dir_all(&consumer).expect("mkdir consumer");
    fs::write(
        consumer.join("panschema.toml"),
        "[schemas.catalog]\npath = \"../catalog-pkg\"\n\n\
         [schemas.audit]\npath = \"../audit-pkg\"\n\n\
         [generate.audit]\nttl = \"out.ttl\"\ndatasets = [\"catalog:audit\"]\n",
    )
    .expect("write manifest");

    let out = run_generate_in(&consumer);
    assert!(
        out.status.success(),
        "generate failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let qualified = fs::read_to_string(consumer.join("out.ttl")).expect("read output");
    assert!(
        qualified.contains("auditedPour"),
        "the qualified dataset's records are in the output"
    );

    // The same dataset by path, under the same block: naming it must render
    // exactly what pathing to it renders. The publishing package stays a
    // dependency, since it is what declares the file a dataset.
    let by_path = tmp.path().join("by-path");
    fs::create_dir_all(&by_path).expect("mkdir consumer");
    fs::write(
        by_path.join("panschema.toml"),
        "[schemas.catalog]\npath = \"../catalog-pkg\"\n\n\
         [schemas.audit]\npath = \"../audit-pkg\"\n\n\
         [generate.audit]\nttl = \"out.ttl\"\n\
         instances = [\"../catalog-pkg/data/audit.yaml\"]\n",
    )
    .expect("write manifest");
    let out = run_generate_in(&by_path);
    assert!(
        out.status.success(),
        "generate failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        qualified,
        fs::read_to_string(by_path.join("out.ttl")).expect("read by-path output"),
        "a qualified name renders exactly what its path renders"
    );
}

fn ask(store: &oxigraph::store::Store, query: &str) -> bool {
    use oxigraph::sparql::{QueryResults, SparqlEvaluator};
    match SparqlEvaluator::new()
        .parse_query(query)
        .unwrap_or_else(|e| panic!("invalid SPARQL: {e}\n{query}"))
        .on_store(store)
        .execute()
        .expect("query runs")
    {
        QueryResults::Boolean(b) => b,
        _ => panic!("expected an ASK result"),
    }
}

fn names_dataset(name: &str, version: &str, schema: &str) -> String {
    format!(
        "ASK {{ ?d a <http://www.w3.org/ns/dcat#Dataset> ; \
         <http://purl.org/dc/terms/identifier> \"{name}\" ; \
         <http://www.w3.org/ns/dcat#version> \"{version}\" ; \
         <http://purl.org/dc/terms/conformsTo> <{schema}> }}"
    )
}

/// The dataset's version is its publishing package's, and its schema the
/// one it conforms to, so a dataset shipped by one package against
/// another's schema carries one package's version and the other's IRI.
#[test]
fn a_generated_graph_names_the_dataset_it_holds() {
    let tmp = tempfile::tempdir().expect("tempdir");
    write_dataset_pkg(tmp.path());
    let catalog_schema =
        fs::read_to_string("../panschema-model/tests/fixtures/catalog.yaml").expect("read schema");
    let with_id = |id: &str| {
        catalog_schema.replace(
            "id: https://example.org/catalog",
            &format!("id: https://example.org/{id}"),
        )
    };
    write_pkg(
        &tmp.path().join("audit-pkg"),
        "audit",
        "2.0.0",
        "audit.yaml",
        &with_id("audit"),
    );

    let consumer = tmp.path().join("consumer");
    fs::create_dir_all(&consumer).expect("mkdir consumer");
    fs::write(
        consumer.join("panschema.toml"),
        "[schemas.catalog]\npath = \"../catalog-pkg\"\n\n\
         [schemas.audit]\npath = \"../audit-pkg\"\n\n\
         [generate.catalog]\nttl = \"records.ttl\"\njsonld = \"records.jsonld\"\n\
         rdfxml = \"records.rdf\"\ndatasets = [\"records\"]\n\n\
         [generate.audit]\nntriples = \"audit.nt\"\ndatasets = [\"catalog:audit\"]\n",
    )
    .expect("write manifest");
    let out = run_generate_in(&consumer);
    assert!(
        out.status.success(),
        "generate failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // The consumer's own package, reached through `path = "."` and a
    // manifest-relative path list: the shape most schema repos have.
    let own = tmp.path().join("own");
    write_pkg(&own, "own", "3.0.0", "own.yaml", &with_id("own"));
    let mut publish = fs::read_to_string(own.join("panschema-publish.toml")).expect("read");
    publish.push_str("\n[[instances]]\nname = \"local\"\ndata = \"data/local.yaml\"\n");
    fs::write(own.join("panschema-publish.toml"), publish).expect("write publish toml");
    fs::create_dir_all(own.join("data")).expect("mkdir own/data");
    fs::write(
        own.join("data/local.yaml"),
        "wines:\n  - id: localPour\n    name: Local Pour\n",
    )
    .expect("write data");
    fs::write(
        own.join("panschema.toml"),
        "[schemas.own]\npath = \".\"\n\n\
         [generate.own]\nttl = \"local.ttl\"\ninstances = [\"data/local.yaml\"]\n",
    )
    .expect("write manifest");
    let out = run_generate_in(&own);
    assert!(
        out.status.success(),
        "generate failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let jsonld = oxigraph::io::RdfFormat::JsonLd {
        profile: oxigraph::io::JsonLdProfileSet::empty(),
    };
    let records = names_dataset("records", "1.0.0", "https://example.org/catalog");
    for (file, format, query) in [
        (
            consumer.join("records.ttl"),
            oxigraph::io::RdfFormat::Turtle,
            records.clone(),
        ),
        (consumer.join("records.jsonld"), jsonld, records.clone()),
        (
            consumer.join("records.rdf"),
            oxigraph::io::RdfFormat::RdfXml,
            records,
        ),
        (
            consumer.join("audit.nt"),
            oxigraph::io::RdfFormat::NTriples,
            names_dataset("audit", "1.0.0", "https://example.org/audit"),
        ),
        (
            own.join("local.ttl"),
            oxigraph::io::RdfFormat::Turtle,
            names_dataset("local", "3.0.0", "https://example.org/own"),
        ),
    ] {
        let file = file.display();
        let content = fs::read_to_string(file.to_string()).expect("read output");
        let store = oxigraph::store::Store::new().expect("store");
        store
            .load_from_slice(format, &content)
            .unwrap_or_else(|e| panic!("{file} does not load: {e}"));
        assert!(
            ask(&store, &query),
            "{file} must name its dataset; got:\n{content}"
        );
    }
}

/// A manifest can list a file no package declares; there is no dataset to
/// name, so the graph says nothing about one and the run says nothing new.
#[test]
fn a_file_no_package_declares_names_no_dataset() {
    let tmp = tempfile::tempdir().expect("tempdir");
    write_dataset_pkg(tmp.path());
    let consumer = tmp.path().join("consumer");
    fs::create_dir_all(&consumer).expect("mkdir consumer");
    fs::write(
        consumer.join("local.yaml"),
        "wines:\n  - id: localPour\n    name: Local Pour\n",
    )
    .expect("write local data");
    fs::write(
        consumer.join("panschema.toml"),
        "[schemas.catalog]\npath = \"../catalog-pkg\"\n\n\
         [generate.catalog]\nttl = \"out.ttl\"\ninstances = [\"local.yaml\"]\n",
    )
    .expect("write manifest");
    let out = run_generate_in(&consumer);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "generate failed: {stderr}");
    assert!(!stderr.contains("warning"), "no warning; got:\n{stderr}");

    let content = fs::read_to_string(consumer.join("out.ttl")).expect("read output");
    let store = oxigraph::store::Store::new().expect("store");
    store
        .load_from_slice(oxigraph::io::RdfFormat::Turtle, &content)
        .expect("output loads");
    assert!(
        !ask(&store, "ASK { ?d a <http://www.w3.org/ns/dcat#Dataset> }"),
        "no dataset node; got:\n{content}"
    );
}

/// A consumer of the catalog package whose `[generate.catalog]` block
/// holds `lines`, after the package gains a second catalog dataset,
/// `cellar`, beside `records`.
fn consumer_of_two_catalog_datasets(parent: &Path, lines: &str) -> std::path::PathBuf {
    write_dataset_pkg(parent);
    let pkg = parent.join("catalog-pkg");
    let publish = fs::read_to_string(pkg.join("panschema-publish.toml")).expect("read publish");
    fs::write(
        pkg.join("panschema-publish.toml"),
        format!("{publish}\n[[instances]]\nname = \"cellar\"\ndata = \"data/cellar.yaml\"\n"),
    )
    .expect("write publish toml");
    fs::write(
        pkg.join("data/cellar.yaml"),
        "wines:\n  - id: cellarPour\n    name: Cellar Pour\n",
    )
    .expect("write cellar data");
    let consumer = parent.join("consumer");
    fs::create_dir_all(&consumer).expect("mkdir consumer");
    fs::write(
        consumer.join("panschema.toml"),
        format!("[schemas.catalog]\npath = \"../catalog-pkg\"\n\n[generate.catalog]\n{lines}\n"),
    )
    .expect("write manifest");
    consumer
}

/// Each single-graph format writes one file per dataset, and each file
/// holds one dataset: its own node, and only its own records.
#[test]
fn a_per_dataset_path_writes_each_dataset_to_its_own_graph() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = consumer_of_two_catalog_datasets(
        tmp.path(),
        "ttl = \"out/{dataset}.ttl\"\njsonld = \"out/{dataset}.jsonld\"\n\
         rdfxml = \"out/{dataset}.rdf\"\nntriples = \"out/{dataset}.nt\"\n\
         instance-graph-json = \"out/{dataset}.json\"\ndatasets = [\"records\", \"cellar\"]",
    );
    let out = run_generate_in(&consumer);
    assert!(
        out.status.success(),
        "generate failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut written: Vec<String> = fs::read_dir(consumer.join("out"))
        .expect("read out/")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    written.sort();
    assert_eq!(
        written,
        [
            "cellar.json",
            "cellar.jsonld",
            "cellar.nt",
            "cellar.rdf",
            "cellar.ttl",
            "records.json",
            "records.jsonld",
            "records.nt",
            "records.rdf",
            "records.ttl",
        ]
    );
    for (dataset, own, other, other_dataset) in [
        ("records", "chateauMorgon", "cellarPour", "cellar"),
        ("cellar", "cellarPour", "chateauMorgon", "records"),
    ] {
        let file = consumer.join(format!("out/{dataset}.ttl"));
        let content = fs::read_to_string(&file)
            .unwrap_or_else(|e| panic!("{} was not written: {e}", file.display()));
        let store = oxigraph::store::Store::new().expect("store");
        store
            .load_from_slice(oxigraph::io::RdfFormat::Turtle, &content)
            .unwrap_or_else(|e| panic!("{dataset}.ttl does not load: {e}"));
        let record = |id: &str| format!("ASK {{ <https://example.org/catalog/{id}> ?p ?o }}");
        assert_eq!(
            (
                ask(
                    &store,
                    &names_dataset(dataset, "1.0.0", "https://example.org/catalog")
                ),
                ask(&store, &record(own)),
                ask(
                    &store,
                    &format!(
                        "ASK {{ ?d <http://purl.org/dc/terms/identifier> \"{other_dataset}\" }}"
                    )
                ),
                ask(&store, &record(other)),
            ),
            (true, true, false, false),
            "{dataset}.ttl: (names itself, holds {own}, names {other_dataset}, holds {other}); \
             got:\n{content}"
        );
    }
}

#[test]
fn generate_refuses_a_per_dataset_path_over_an_undeclared_file() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = consumer_of_two_catalog_datasets(
        tmp.path(),
        "ttl = \"out/{dataset}.ttl\"\ninstances = [\"local.yaml\"]\ndatasets = [\"records\"]",
    );
    fs::write(
        consumer.join("local.yaml"),
        "wines:\n  - id: localPour\n    name: Local Pour\n",
    )
    .expect("write local data");
    let out = run_generate_in(&consumer);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        (out.status.code(), stderr.contains("local.yaml")),
        (COULD_NOT_RUN, true),
        "the refusal names the undeclared file; got:\n{stderr}"
    );
}

/// The placeholder names a file by the dataset it holds, which only an
/// instance-graph output does.
#[test]
fn a_per_dataset_path_on_a_schema_only_output_is_refused() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = consumer_of_two_catalog_datasets(
        tmp.path(),
        "shacl = \"out/{dataset}.shacl.ttl\"\ndatasets = [\"records\"]",
    );
    let out = run_generate_in(&consumer);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        (
            out.status.code(),
            stderr.contains("shacl") && stderr.contains("{dataset}")
        ),
        (COULD_NOT_RUN, true),
        "the refusal names the format and the placeholder; got:\n{stderr}"
    );
}

/// Only a package declares a dataset, so without a manifest there is no
/// name to substitute.
#[test]
fn a_per_dataset_output_without_a_manifest_is_refused() {
    let scratch = tempfile::tempdir().expect("tempdir");
    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "generate",
            "--schema",
            "tests/fixtures/wine_catalog.yaml",
            "--instances",
            "tests/fixtures/wine_instances.yaml",
            "--format",
            "ttl",
            "--output",
            scratch.path().join("{dataset}.ttl").to_str().unwrap(),
        ])
        .output()
        .expect("run panschema generate");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        (
            out.status.code(),
            stderr.contains("{dataset}"),
            scratch.path().join("{dataset}.ttl").exists()
        ),
        (COULD_NOT_RUN, true, false),
        "(exit code, names the placeholder, writes a literal file); got:\n{stderr}"
    );
}

#[test]
fn check_reports_drift_in_each_per_dataset_file() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = consumer_of_two_catalog_datasets(
        tmp.path(),
        "ttl = \"out/{dataset}.ttl\"\ndatasets = [\"records\", \"cellar\"]",
    );
    assert!(
        run_generate_in(&consumer).status.success(),
        "first generate"
    );
    let cellar = consumer.join("out/cellar.ttl");
    fs::write(&cellar, "# stale\n").expect("stale the cellar graph");
    let out = run_in(&consumer, &["generate", "--check"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        (
            out.status.code(),
            stderr.contains("cellar.ttl"),
            stderr.contains("records.ttl")
        ),
        (FOUND, true, false),
        "(exit code, reports cellar.ttl, reports records.ttl); got:\n{stderr}"
    );
}

/// A consumer whose `linkml_data` copies the catalog's `records`, listed by
/// path, and the datasets `datasets` names, after `cellar` is rewritten with
/// a comment and flow style that only a byte copy keeps.
fn consumer_copying_catalog_data(parent: &Path, datasets: &str) -> std::path::PathBuf {
    let consumer = consumer_of_two_catalog_datasets(
        parent,
        &format!(
            "linkml_data = \"fixtures/{{dataset}}.yaml\"\n\
             instances = [\"../catalog-pkg/data/records.yaml\"]\ndatasets = {datasets}"
        ),
    );
    fs::write(
        parent.join("catalog-pkg/data/cellar.yaml"),
        "# kept by hand\nwines:\n  - {id: cellarPour, name: 'Cellar Pour'}\n",
    )
    .expect("write cellar data");
    consumer
}

/// `linkml_data` copies each dataset the entry ships, listed by path or
/// named, byte for byte as its package publishes it, one copy per dataset
/// however many ways the entry reaches it, and fresh copies pass
/// `generate --check`.
#[test]
fn linkml_data_copies_each_shipped_dataset_as_published() {
    for datasets in [r#"["cellar"]"#, r#"["records", "cellar"]"#] {
        let tmp = tempfile::tempdir().expect("tempdir");
        let consumer = consumer_copying_catalog_data(tmp.path(), datasets);
        let out = run_generate_in(&consumer);
        assert!(
            out.status.success(),
            "datasets = {datasets}: generate failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        for dataset in ["records", "cellar"] {
            let published = fs::read(tmp.path().join(format!("catalog-pkg/data/{dataset}.yaml")))
                .unwrap_or_else(|e| panic!("read published {dataset}.yaml: {e}"));
            assert_eq!(
                fs::read(consumer.join(format!("fixtures/{dataset}.yaml"))).ok(),
                Some(published),
                "datasets = {datasets}: {dataset}.yaml is a byte copy of the published file"
            );
        }
        let check = run_in(&consumer, &["generate", "--check"]);
        assert!(
            check.status.success(),
            "datasets = {datasets}: fresh copies pass --check: {}",
            String::from_utf8_lossy(&check.stderr)
        );
    }
}

/// Once the producer's data moves, `generate --check` names the copy it
/// left behind, only that one, and leaves it as it was.
#[test]
fn linkml_data_check_reports_a_copy_the_producer_moved() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = consumer_copying_catalog_data(tmp.path(), r#"["cellar"]"#);
    assert!(
        run_generate_in(&consumer).status.success(),
        "first generate"
    );
    let copy = consumer.join("fixtures/cellar.yaml");
    let before = fs::read(&copy).expect("read the cellar copy");
    fs::write(
        tmp.path().join("catalog-pkg/data/cellar.yaml"),
        "wines:\n  - id: cellarPour\n    name: Cellar Pour, Recorked\n",
    )
    .expect("move the producer's cellar data");
    let check = run_in(&consumer, &["generate", "--check"]);
    let stderr = String::from_utf8_lossy(&check.stderr);
    assert_eq!(
        (
            check.status.code(),
            stderr.contains("cellar.yaml"),
            stderr.contains("records.yaml"),
            fs::read(&copy).ok() == Some(before)
        ),
        (FOUND, true, false, true),
        "(exit code, reports cellar.yaml, reports records.yaml, leaves the copy); got:\n{stderr}"
    );
}

/// One path cannot hold two datasets' files, so without `{dataset}` the
/// entry is refused by its datasets' names before any of its outputs is
/// written.
#[test]
fn linkml_data_without_the_placeholder_refuses_several_datasets() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = consumer_of_two_catalog_datasets(
        tmp.path(),
        "shacl = \"out.shacl.ttl\"\nlinkml_data = \"fixtures/all.yaml\"\n\
         datasets = [\"records\", \"cellar\"]",
    );
    let out = run_generate_in(&consumer);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        (
            out.status.code(),
            stderr.contains("`records`") && stderr.contains("`cellar`"),
            stderr.contains("{dataset}"),
            consumer.join("fixtures/all.yaml").exists(),
            consumer.join("out.shacl.ttl").exists()
        ),
        (COULD_NOT_RUN, true, true, false, false),
        "(exit code, names both datasets, names the placeholder, writes the copy, \
         writes the entry's other output); got:\n{stderr}"
    );
}

/// The package states which schema each dataset conforms to, so naming one
/// under the wrong block fails with the block it belongs under, and a name
/// the package does not publish fails with the ones it does.
#[test]
fn a_misnamed_dataset_says_what_the_package_publishes() {
    let tmp = tempfile::tempdir().expect("tempdir");
    write_dataset_pkg(tmp.path());
    let consumer = tmp.path().join("consumer");
    fs::create_dir_all(&consumer).expect("mkdir consumer");

    // The last case lists the file by path: the package still says which
    // schema it conforms to, so the path route refuses what naming refuses.
    for (named, expected) in [
        ("datasets = [\"nope\"]", "publishes no dataset named `nope`"),
        ("datasets = [\"audit\"]", "conforms to schema `audit`"),
        (
            "instances = [\"../catalog-pkg/data/audit.yaml\"]",
            "conforms to schema `audit`",
        ),
    ] {
        fs::write(
            consumer.join("panschema.toml"),
            format!(
                "[schemas.catalog]\npath = \"../catalog-pkg\"\n\n\
                 [generate.catalog]\nttl = \"out.ttl\"\n{named}\n"
            ),
        )
        .expect("write manifest");
        let out = run_generate_in(&consumer);
        assert_eq!(
            out.status.code(),
            COULD_NOT_RUN,
            "`{named}` must not generate"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(expected),
            "`{named}`: expected {expected:?}, got {stderr}"
        );
    }
}

#[test]
fn class_card_surfaces_mixins_slots_and_resolved_xrefs() {
    let site = generate_site("tests/fixtures/class_card_dogfood.yaml", &[]);
    let output_dir = site.path();

    let html =
        fs::read_to_string(output_dir.join("index.html")).expect("Failed to read index.html");
    let doc_card = extract_class_card(&html, "Document");
    assert!(
        doc_card.contains(r##"href="#class-Auditable""##),
        "Document card missing anchor to Auditable mixin; got:\n{doc_card}"
    );
    assert!(
        doc_card.contains(r##"href="#class-Publishable""##),
        "Document card missing anchor to Publishable mixin; got:\n{doc_card}"
    );
    assert!(
        doc_card.contains(r##"href="#enum-Status""##),
        "Document card missing resolved Status xref; got:\n{doc_card}"
    );
    assert!(
        !doc_card.contains("[[Status]]"),
        "literal [[Status]] should not remain; got:\n{doc_card}"
    );
    assert!(doc_card.contains("Slots"), "missing Slots section");
    assert!(
        doc_card.contains("title") && doc_card.contains("body"),
        "Document slots not surfaced; got:\n{doc_card}"
    );

    let report_card = extract_class_card(&html, "Report");
    assert!(
        report_card.contains("refined here"),
        "Report card missing 'refined here' flag for body slot_usage override; got:\n{report_card}"
    );

    assert!(
        html.contains("cco") && html.contains("https://www.commoncoreontologies.org/"),
        "cco prefix declaration missing from rendered HTML"
    );
    assert!(
        html.contains("obo") && html.contains("http://purl.obolibrary.org/obo/"),
        "obo prefix declaration missing from rendered HTML"
    );
}

fn extract_class_card<'a>(html: &'a str, class_id: &str) -> &'a str {
    element_by_id(html, &format!("class-{class_id}"), "</article>")
}

/// The element carrying `id`, from its `id` attribute to `close_tag`. The
/// anchor is the attribute with its leading space, so a `data-id` or any
/// other attribute ending in `id` cannot start the slice.
fn element_by_id<'a>(html: &'a str, id: &str, close_tag: &str) -> &'a str {
    let anchor = format!(r##" id="{id}""##);
    let start = html
        .find(&anchor)
        .unwrap_or_else(|| panic!("no element with id `{id}`"));
    let end = html[start..]
        .find(close_tag)
        .map(|n| start + n)
        .unwrap_or_else(|| panic!("element `{id}` has no `{close_tag}`"));
    &html[start..end]
}

/// The `<section id="{id}">` of a generated page, up to its closing tag.
fn section<'a>(html: &'a str, id: &str) -> &'a str {
    element_by_id(html, id, "</section>")
}

/// The content panel of the instance dataset at `index`: the panel whose
/// opening tag carries that index, up to the next panel or the end of the
/// instances section. The meta panel carries a second class, so its tag
/// never matches the bare class attribute.
fn dataset_panel(html: &str, index: usize) -> &str {
    let class_attr = r#"class="instance-dataset-panel""#;
    let index_attr = format!(r#"data-instance-dataset="{index}""#);
    let start = html
        .match_indices(class_attr)
        .map(|(at, _)| at)
        .find(|&at| {
            let tag_end = html[at..].find('>').map_or(html.len(), |n| at + n);
            html[at..tag_end].contains(&index_attr)
        })
        .unwrap_or_else(|| panic!("dataset panel {index} not found"));
    let rest = &html[start + class_attr.len()..];
    let end = [rest.find(class_attr), rest.find("</section>")]
        .into_iter()
        .flatten()
        .min()
        .map_or(html.len(), |n| start + class_attr.len() + n);
    &html[start..end]
}

/// Parse a `window.<name> = <json>;` assignment embedded in generated HTML,
/// returning the JSON value. Robust to trailing content after the value
/// (parses the first JSON value following the marker).
fn extract_json_assignment(html: &str, name: &str) -> serde_json::Value {
    let marker = format!("window.{name} = ");
    let start = html.find(&marker).expect("assignment marker present") + marker.len();
    serde_json::Deserializer::from_str(&html[start..])
        .into_iter::<serde_json::Value>()
        .next()
        .expect("a JSON value follows the marker")
        .expect("the embedded JSON parses")
}

#[test]
fn class_card_and_graph_hover_agree_on_slot_usage_refined_range() {
    // Cross-writer consistency: a slot refined via `slot_usage` must
    // show the refined range in BOTH the HTML class card and the
    // graph hover payload embedded in the same page. Both writers
    // resolve through the shared resolver, and this pins that
    // neither regresses to the slot's global un-refined definition.
    let schema_yaml = r#"
id: https://example.org/xwriter
name: xwriter
prefixes:
  linkml: https://w3id.org/linkml/
default_range: string
classes:
  Activity:
    attributes:
      wasGeneratedBy:
        range: Activity
  QuestionFormation:
    is_a: Activity
  Question:
    is_a: Activity
    slot_usage:
      wasGeneratedBy:
        range: QuestionFormation
"#;
    let scratch = tempfile::tempdir().expect("tempdir");
    let tmp = scratch.path();
    let schema_path = tmp.join("schema.yaml");
    fs::write(&schema_path, schema_yaml).unwrap();
    let site = generate_site(schema_path.to_str().unwrap(), &[]);
    let output_dir = site.path();

    let html = fs::read_to_string(output_dir.join("index.html")).expect("read index.html");

    // HTML side: Question's card lists wasGeneratedBy with the
    // refined range as the linked class.
    let question_card = extract_class_card(&html, "Question");
    assert!(
        question_card.contains("wasGeneratedBy"),
        "Question card must list the refined slot; got: {question_card}"
    );
    assert!(
        question_card.contains(r##"href="#class-QuestionFormation""##),
        "Question card must link the refined range QuestionFormation; got: {question_card}"
    );

    // Graph side: the embedded graph JSON's kindMetadata for
    // class:Question carries the same refined range.
    let marker = "window.__PANSCHEMA_GRAPH_DATA__ = ";
    let start = html.find(marker).expect("embedded graph JSON") + marker.len();
    let end = html[start..].find(";\n").map(|n| start + n).unwrap();
    let graph: serde_json::Value =
        serde_json::from_str(&html[start..end]).expect("graph JSON parses");
    let question_node = graph["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["id"] == "class:Question")
        .expect("class:Question node");
    let slots = question_node["kind_metadata"]["slots"].as_array().unwrap();
    let was_generated_by = slots
        .iter()
        .find(|s| s["name"] == "wasGeneratedBy")
        .expect("wasGeneratedBy in hover slots");
    assert_eq!(
        was_generated_by["range"], "QuestionFormation",
        "hover payload must carry the refined range, matching the class card"
    );
}

#[test]
fn every_graph_node_has_a_matching_html_card() {
    // The graph hover reuses each node's rendered HTML card, looked up by
    // `id="<kind>-<name>"`; the JS `buildCompactNodeHover` is only a thin
    // last resort. This pins the invariant that makes that reuse safe:
    // every graph node id `<kind>:<name>` has a matching card element, so
    // the fallback is never the real render path.
    let site = generate_site("tests/fixtures/reference.ttl", &[]);
    let output_dir = site.path();
    let html = fs::read_to_string(output_dir.join("index.html")).expect("read index.html");

    // Pull the embedded graph object (`window.__PANSCHEMA_GRAPH_DATA__ =
    // {...};`). A streaming parse reads exactly the first JSON value, so a
    // `;` inside a description string can't truncate it.
    let marker = "window.__PANSCHEMA_GRAPH_DATA__ = ";
    let start = html.find(marker).expect("embedded graph data") + marker.len();
    let graph: serde_json::Value = serde_json::Deserializer::from_str(&html[start..])
        .into_iter()
        .next()
        .expect("a graph JSON value")
        .expect("valid graph JSON");

    let nodes = graph["nodes"].as_array().expect("nodes array");
    assert!(!nodes.is_empty(), "reference schema should produce nodes");
    for node in nodes {
        let id = node["id"].as_str().expect("node id string");
        let (kind, name) = id.split_once(':').expect("node id is `<kind>:<name>`");
        let card_id = format!("id=\"{kind}-{name}\"");
        assert!(
            html.contains(&card_id),
            "graph node `{id}` has no matching HTML card (`{card_id}`) — the hover would fall back",
        );
    }
}

#[test]
fn generates_documentation_from_reference_ontology() {
    let site = generate_site("tests/fixtures/reference.ttl", &[]);
    let output_dir = site.path();

    let index_path = output_dir.join("index.html");
    assert!(index_path.exists(), "index.html was not generated");

    let html = fs::read_to_string(&index_path).expect("Failed to read index.html");

    // Verify key content
    assert!(
        html.contains("<title>panschema Reference Ontology</title>"),
        "the document title should be the ontology title"
    );
    assert!(
        html.contains("http://example.org/panschema/reference"),
        "Missing ontology IRI"
    );
    assert!(html.contains("0.2.0"), "Missing version");
    assert!(
        section(&html, "metadata").contains("A reference ontology for testing"),
        "the metadata card should carry the description"
    );

    // Verify graph visualization is included
    assert!(
        html.contains("__PANSCHEMA_GRAPH_DATA__"),
        "Missing graph data JSON"
    );
    assert!(
        html.contains("graph-visualization"),
        "Missing graph visualization section"
    );
    assert!(
        html.contains("graph-canvas"),
        "Missing graph canvas element"
    );

    // Verify graph data contains expected nodes
    assert!(
        html.contains("class:Animal"),
        "Missing Animal class in graph data"
    );
    assert!(
        html.contains("class:Dog"),
        "Missing Dog class in graph data"
    );
    assert!(
        html.contains("subclass_of"),
        "Missing subclass_of edges in graph data"
    );
}

#[test]
fn classes_section_renders_is_a_hierarchy_with_flat_toggle() {
    // The reference ontology's Animal → Mammal → Dog chain must come
    // out as semantically nested lists, with Person (no is_a, no
    // descendants) flat alongside; the Flat/Tree toggle and the
    // alphabetical order ranks the flat view sorts by are part of the
    // same page.
    let site = generate_site("tests/fixtures/reference.ttl", &[]);
    let output_dir = site.path();

    let html = fs::read_to_string(output_dir.join("index.html")).expect("read index.html");

    // Semantic nesting: each level of the chain opens a child <ul>
    // before the next card appears.
    let tree_start = html.find(r#"<ul class="class-tree">"#).expect("tree root");
    let animal = html.find(r##"id="class-Animal""##).expect("Animal card");
    let mammal = html.find(r##"id="class-Mammal""##).expect("Mammal card");
    let dog = html.find(r##"id="class-Dog""##).expect("Dog card");
    assert!(tree_start < animal && animal < mammal && mammal < dog);
    assert!(
        html[animal..mammal].contains(r#"<ul class="class-tree-children">"#),
        "Mammal must open inside Animal's child list"
    );
    assert!(
        html[mammal..dog].contains(r#"<ul class="class-tree-children">"#),
        "Dog must open inside Mammal's child list"
    );

    // Each class renders exactly one card, so #class-Foo anchors keep
    // working in both views.
    for id in ["Animal", "Mammal", "Dog", "Cat", "Pet", "Person"] {
        let anchor = format!(r##"id="class-{id}""##);
        assert_eq!(
            html.matches(&anchor).count(),
            1,
            "exactly one card for {id}"
        );
    }

    // Disconnected root: Person sits at the tree's top level. The Animal
    // subtree (Mammal → {Cat, Dog}, then Pet) fully closes before
    // Person's top-level <li>; Pet, Animal's last child, emits the final
    // `</ul></li>` that closes Animal's level.
    let pet = html.find(r##"id="class-Pet""##).expect("Pet card");
    let person = html.find(r##"id="class-Person""##).expect("Person card");
    assert!(
        dog < pet && pet < person,
        "Pet nests under Animal before Person"
    );
    assert!(
        html[pet..person].contains("</ul></li>"),
        "the Animal subtree must close before Person's top-level entry"
    );

    // Flat view sorts by --flat-order rank; ranks follow alphabetical
    // order: Animal, Cat, Dog, Mammal, Person, Pet.
    for (id, rank) in [
        ("Animal", 0),
        ("Cat", 1),
        ("Dog", 2),
        ("Mammal", 3),
        ("Person", 4),
        ("Pet", 5),
    ] {
        let card = html.find(&format!(r##"id="class-{id}""##)).unwrap();
        let node_start = html[..card].rfind("<li class=\"class-tree-node\"").unwrap();
        assert!(
            html[node_start..card].contains(&format!("--flat-order: {rank}")),
            "{id} must carry alphabetical rank {rank}"
        );
    }

    // The Flat/Tree toggle ships with the page and defaults to tree.
    assert!(
        html.contains(r#"data-view="tree""#),
        "tree is the default view"
    );
    assert!(
        html.contains(r#"class="view-toggle-btn" data-view="flat""#),
        "flat toggle button present"
    );
    assert!(
        html.contains("panschema-classes-view"),
        "view preference persists via localStorage key"
    );
}

#[test]
fn generates_documentation_from_linkml_yaml() {
    let site = generate_site("../panschema-model/tests/fixtures/sample_schema.yaml", &[]);
    let output_dir = site.path();

    let index_path = output_dir.join("index.html");
    assert!(index_path.exists(), "index.html was not generated");

    let html = fs::read_to_string(&index_path).expect("Failed to read index.html");

    // Verify key content from YAML schema
    assert!(
        html.contains("<title>Sample LinkML Schema</title>"),
        "the document title should be the schema title"
    );
    assert!(
        html.contains("https://example.org/sample"),
        "Missing schema IRI"
    );
    assert!(html.contains("1.0.0"), "Missing version");
    assert!(
        section(&html, "metadata").contains("A sample schema for testing"),
        "the metadata card should carry the description"
    );

    // Verify classes are rendered
    assert!(html.contains("Person"), "Missing Person class");
    assert!(html.contains("Organization"), "Missing Organization class");
    assert!(
        extract_class_card(&html, "Person").contains("A human being"),
        "the Person card should carry its description"
    );
}

#[test]
fn owl_roundtrip_preserves_schema() {
    use panschema::io::FormatRegistry;
    use std::path::PathBuf;

    let input_path = PathBuf::from("tests/fixtures/reference.ttl");
    let scratch = tempfile::tempdir().expect("tempdir");
    let output_dir = scratch.path();

    let output_path = output_dir.join("roundtrip.ttl");

    let registry = FormatRegistry::with_defaults();

    // Read the reference ontology
    let reader = registry
        .reader_for_path(&input_path)
        .expect("Should find TTL reader");
    let schema = reader.read(&input_path).expect("Should parse TTL file");

    // Write to TTL
    let writer = registry
        .writer_for_format("ttl")
        .expect("Should find TTL writer");
    writer
        .write(&schema, &output_path)
        .expect("Should write TTL file");

    // Verify the output file exists and is parseable
    assert!(output_path.exists(), "Output TTL file should exist");

    // Read back the written file
    let schema2 = reader
        .read(&output_path)
        .expect("Should parse written TTL file");

    // Verify key data is preserved
    assert_eq!(schema.name, schema2.name);
    assert_eq!(schema.title, schema2.title);
    assert_eq!(schema.version, schema2.version);
    assert_eq!(schema.classes.len(), schema2.classes.len());
    assert_eq!(schema.slots.len(), schema2.slots.len());

    // Enriched constructs must survive Turtle → IR → Turtle → IR. Without
    // the reader parsing each construct back, the writer's output would be
    // silently dropped on read-back and these assertions would fail.

    // owl:deprecated → deprecated flag (RDF carries only the boolean, so
    // the note is empty but present).
    let pet = schema2.classes.get("Pet").expect("Pet class preserved");
    assert!(
        pet.deprecated.is_some(),
        "owl:deprecated must survive round-trip"
    );

    // skos:altLabel → aliases; rdfs:seeAlso → see_also.
    let person = schema2.classes.get("Person").expect("Person preserved");
    let mut aliases = person.aliases.clone();
    aliases.sort();
    assert_eq!(
        aliases,
        vec!["Human", "Individual"],
        "skos:altLabel must survive round-trip"
    );
    assert_eq!(
        person.see_also,
        vec!["http://xmlns.com/foaf/0.1/Person"],
        "rdfs:seeAlso must survive round-trip"
    );

    // skos:exactMatch → exact_mappings (on a class and a slot).
    assert_eq!(
        person.exact_mappings,
        vec!["http://schema.org/Person"],
        "class skos:exactMatch must survive round-trip"
    );
    let owns = schema2.slots.get("owns").expect("owns slot preserved");
    assert_eq!(
        owns.exact_mappings,
        vec!["http://purl.org/dc/terms/relation"],
        "slot skos:exactMatch must survive round-trip"
    );

    // skos:closeMatch → close_mappings.
    let cat = schema2.classes.get("Cat").expect("Cat class preserved");
    assert_eq!(
        cat.close_mappings,
        vec!["http://dbpedia.org/resource/Cat"],
        "skos:closeMatch must survive round-trip"
    );

    // owl:SymmetricProperty / owl:TransitiveProperty → characteristic bools.
    let related = schema2.slots.get("relatedTo").expect("relatedTo preserved");
    assert!(
        related.symmetric && related.transitive,
        "OWL property characteristics must survive round-trip"
    );

    // owl:inverseOf → inverse.
    assert_eq!(
        owns.inverse.as_deref(),
        Some("hasOwner"),
        "owl:inverseOf must survive round-trip"
    );
}

#[test]
fn no_graph_flag_disables_graph_visualization() {
    let site = generate_site("tests/fixtures/reference.ttl", &["--no-graph"]);
    let output_dir = site.path();

    let index_path = output_dir.join("index.html");
    assert!(index_path.exists(), "index.html was not generated");

    let html = fs::read_to_string(&index_path).expect("Failed to read index.html");

    // Verify graph visualization is NOT included
    assert!(
        !html.contains("__PANSCHEMA_GRAPH_DATA__"),
        "Graph data should not be present with --no-graph"
    );
    assert!(
        !html.contains("graph-visualization"),
        "Graph visualization section should not be present with --no-graph"
    );
}

#[test]
fn generate_instances_renders_linkml_data_as_the_instance_graph() {
    let site = generate_site(
        "tests/fixtures/wine_catalog.yaml",
        &["--instances", "tests/fixtures/wine_instances.yaml"],
    );
    let output_dir = site.path();

    let html = fs::read_to_string(output_dir.join("index.html")).expect("read index.html");

    // The instance graph is embedded from the LinkML data file, even though
    // the schema declares no OWL individuals — a canvas and its A-box data.
    assert!(
        html.contains("instance-graph-canvas"),
        "the instance-graph canvas should be present"
    );
    assert!(
        html.contains("__PANSCHEMA_INSTANCE_GRAPHS__"),
        "the LinkML A-box should be embedded as instance-graph data"
    );

    // Each record became a typed node; each class-ranged scalar an edge.
    let graphs = extract_json_assignment(&html, "__PANSCHEMA_INSTANCE_GRAPHS__");
    let data = &graphs.as_array().expect("payload array")[0]["data"];
    assert_eq!(
        data["nodes"].as_array().expect("nodes").len(),
        4,
        "two wines + two wineries → four instance nodes"
    );
    assert_eq!(
        data["edges"].as_array().expect("edges").len(),
        2,
        "each wine's produced_by is a reference edge to its winery"
    );

    // A record's identifier-keyed reference resolves to the target node's id.
    let edges = data["edges"].as_array().unwrap();
    assert!(
        edges
            .iter()
            .any(|e| e["source"] == "individual:chateauMorgon"
                && e["target"] == "individual:morgonEstate"
                && e["label"] == "produced_by"),
        "the produced_by edge should connect the wine to its winery, got {edges:?}"
    );
}

#[test]
fn generate_reports_conformance_violations_in_the_instance_data() {
    // A duplicate identifier is a conformance violation that the
    // reference-integrity check can't see. Embedding an A-box into an output
    // must report it, not just dangling references — otherwise a broken
    // dataset publishes onto a docs site silently.
    let scratch = tempfile::tempdir().expect("tempdir");
    let dir = scratch.path();

    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "generate",
            "--schema",
            "tests/fixtures/wine_catalog.yaml",
            "--instances",
            "tests/fixtures/wine_instances_duplicate_id.yaml",
            "--output",
            dir.to_str().unwrap(),
        ])
        .output()
        .expect("run panschema");
    assert!(out.status.success(), "non-strict generation should succeed");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("chateauMorgon") && stderr.contains("more than one record"),
        "the duplicate identifier should warn, naming the id; got: {stderr}"
    );

    // Under --strict the same violation is a hard failure, as a dangling
    // reference already is.
    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "generate",
            "--schema",
            "tests/fixtures/wine_catalog.yaml",
            "--instances",
            "tests/fixtures/wine_instances_duplicate_id.yaml",
            "--output",
            dir.to_str().unwrap(),
            "--strict",
        ])
        .output()
        .expect("run panschema");
    assert_eq!(
        out.status.code(),
        FOUND,
        "--strict must fail on a non-conforming A-box"
    );
}

#[test]
fn generate_carries_several_curated_instance_graphs() {
    let site = generate_site(
        "tests/fixtures/wine_catalog.yaml",
        &[
            "--instances",
            "tests/fixtures/wine_instances_preview.yaml",
            "--instances",
            "tests/fixtures/wine_instances.yaml",
        ],
    );
    let output_dir = site.path();

    let html = fs::read_to_string(output_dir.join("index.html")).expect("read index.html");

    // Both graphs are declared, so the reader gets a selector naming each by
    // its file stem, and a content panel per dataset.
    assert!(
        html.contains(r#"role="tablist""#),
        "several datasets must offer a selector"
    );
    assert!(
        html.contains(">wine_instances_preview") && html.contains(">wine_instances"),
        "each dataset is named after its file; got selector-less page"
    );
    assert_eq!(
        html.matches(r#"class="instance-dataset-panel""#).count(),
        2,
        "one content panel per declared dataset"
    );
    assert!(
        html.contains(r#"data-instance-dataset="1" hidden>"#),
        "only the first dataset shows before the reader picks another"
    );

    // Individuals from both A-boxes are in the page, each in its own panel.
    let (preview, worked) = (dataset_panel(&html, 0), dataset_panel(&html, 1));
    assert!(
        preview.contains("Preview Pinot") && !preview.contains("Château Morgon"),
        "the first panel holds only the preview dataset; got: {preview}"
    );
    assert!(
        worked.contains("Château Morgon") && !worked.contains("Preview Pinot"),
        "the second panel holds only the worked dataset; got: {worked}"
    );

    // Each payload entry carries its own graph, in declaration order.
    let graphs = extract_json_assignment(&html, "__PANSCHEMA_INSTANCE_GRAPHS__");
    let entries = graphs.as_array().expect("payload array");
    assert_eq!(entries.len(), 2, "one payload per declared dataset");
    assert_eq!(entries[0]["name"], "wine_instances_preview");
    assert_eq!(
        entries[0]["data"]["nodes"].as_array().expect("nodes").len(),
        2,
        "the preview carries only its own wine and winery"
    );
    assert_eq!(entries[1]["name"], "wine_instances");
    assert_eq!(
        entries[1]["data"]["nodes"].as_array().expect("nodes").len(),
        4,
        "the worked example carries its own four records"
    );
}

#[test]
fn single_a_box_formats_reject_several_instances_files() {
    let scratch = tempfile::tempdir().expect("tempdir");
    let dir = scratch.path();

    // ttl folds one A-box into the emitted graph; several files have no
    // unambiguous meaning, so the build must say so rather than pick one.
    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "generate",
            "--schema",
            "tests/fixtures/wine_catalog.yaml",
            "--instances",
            "tests/fixtures/wine_instances_preview.yaml",
            "--instances",
            "tests/fixtures/wine_instances.yaml",
            "--format",
            "ttl",
            "--output",
            dir.join("out.ttl").to_str().unwrap(),
        ])
        .output()
        .expect("Failed to execute panschema");
    assert_eq!(
        out.status.code(),
        COULD_NOT_RUN,
        "several A-boxes for a single-graph format must fail"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("single instance graph") && stderr.contains("HTML"),
        "the error should explain the limit and the alternative; got: {stderr}"
    );
}

#[test]
fn instances_flag_warns_only_for_formats_that_ignore_it() {
    let scratch = tempfile::tempdir().expect("tempdir");
    let dir = scratch.path();

    // With --instances on a format that consumes neither the graph nor the
    // A-box (e.g. rust), the flag is ignored — warn so the omission isn't
    // silent.
    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "generate",
            "--schema",
            "tests/fixtures/wine_catalog.yaml",
            "--instances",
            "tests/fixtures/wine_instances.yaml",
            "--format",
            "rust",
            "--output",
            dir.join("with.rs").to_str().unwrap(),
        ])
        .output()
        .expect("run panschema");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--instances only affects the HTML, RDF, and instance-graph-json"),
        "a format that ignores --instances should warn; got: {stderr}"
    );

    // An RDF format consumes --instances (the A-box emits), so no warning.
    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "generate",
            "--schema",
            "tests/fixtures/wine_catalog.yaml",
            "--instances",
            "tests/fixtures/wine_instances.yaml",
            "--format",
            "ttl",
            "--output",
            dir.join("with.ttl").to_str().unwrap(),
        ])
        .output()
        .expect("run panschema");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("only affects"),
        "an RDF format with --instances should not warn; got: {stderr}"
    );

    // The same format without --instances does not warn either.
    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "generate",
            "--schema",
            "tests/fixtures/wine_catalog.yaml",
            "--format",
            "ttl",
            "--output",
            dir.join("without.ttl").to_str().unwrap(),
        ])
        .output()
        .expect("run panschema");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("--instances"),
        "no --instances warning should appear without the flag; got: {stderr}"
    );
}

#[test]
fn verify_command_exit_code_reflects_conformance() {
    // Conforming data verifies clean and exits zero.
    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "verify",
            "--schema",
            "tests/fixtures/wine_catalog.yaml",
            "--data",
            "tests/fixtures/wine_instances.yaml",
        ])
        .output()
        .expect("run panschema");
    assert!(
        out.status.success(),
        "conforming data should exit zero; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("conforms to"),
        "a clean verification should report conformance"
    );

    // A dangling reference is a violation, named on stderr, alone or among
    // several data files.
    let dangling = "tests/fixtures/wine_instances_dangling.yaml";
    for data in [
        &["--data", dangling][..],
        &[
            "--data",
            "tests/fixtures/wine_instances.yaml",
            "--data",
            dangling,
        ][..],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
            .args(["verify", "--schema", "tests/fixtures/wine_catalog.yaml"])
            .args(data)
            .output()
            .expect("run panschema");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            FOUND,
            "non-conforming data in {data:?} is a finding; stderr:\n{stderr}"
        );
        assert!(
            stderr.contains("ghostWinery"),
            "the violation names the dangling reference; stderr:\n{stderr}"
        );
    }

    // The retired name is a hard break that still points the way.
    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "validate",
            "--schema",
            "tests/fixtures/wine_catalog.yaml",
            "--data",
            "tests/fixtures/wine_instances.yaml",
        ])
        .output()
        .expect("run panschema");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        (
            out.status.code(),
            stderr.contains("renamed to `panschema verify`")
        ),
        (COULD_NOT_RUN, true),
        "`validate` fails and names its replacement; got: {stderr}"
    );
}

#[test]
fn per_file_verify_fails_a_held_record_over_its_count_bound() {
    let tmp = tempfile::tempdir().expect("tempdir");
    fs::write(
        tmp.path().join("schema.yaml"),
        "id: https://example.org/s\nname: s\nclasses:\n  Shelf:\n    tree_root: true\n    \
         attributes:\n      id: {identifier: true}\n      capacity: {range: integer, \
         annotations: {bounds_count_of: {value: {counted_slot: items}}}}\n      bins: {range: \
         Bin, multivalued: true, inlined_as_list: true}\n  Bin:\n    attributes:\n      id: \
         {identifier: true}\n      items: {range: string, multivalued: true}\n",
    )
    .expect("write schema");
    fs::write(
        tmp.path().join("data.yaml"),
        "id: s1\ncapacity: 2\nbins:\n  - {id: b1, items: [a, b]}\n  - {id: b2, items: [a, b, c]}\n",
    )
    .expect("write data");
    let out = run_in(
        tmp.path(),
        &[
            "verify",
            "--schema",
            "schema.yaml",
            "--data",
            "data.yaml",
            "--message-format",
            "json",
        ],
    );
    let lines = json_lines(&out);
    let exceeded: Vec<(&str, &str)> = lines
        .iter()
        .filter(|line| line["kind"] == "count-bound/exceeded")
        .map(|line| {
            (
                line["place"].as_str().unwrap_or_default(),
                line["level"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        exceeded,
        vec![("b2", "error")],
        "only the bin over its shelf's bound is reported; got:\n{lines:#?}"
    );
    assert_eq!(out.status.code(), FOUND, "stderr: {}", stderr_of(&out));
}

#[test]
fn verify_reports_ids_that_mint_one_iri_across_two_data_files() {
    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "verify",
            "--schema",
            "tests/fixtures/wine_catalog.yaml",
            "--data",
            "tests/fixtures/wine_instances.yaml",
            "--data",
            "tests/fixtures/wine_instances_second_dataset.yaml",
            "--message-format",
            "json",
        ])
        .output()
        .expect("run panschema");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let lines = json_lines(&out);
    assert!(
        lines
            .iter()
            .any(|line| line["kind"] == "dataset/iri-collision"
                && line["level"] == "note"
                && line["file"].is_null()),
        "the collision is a note about no one file; got:\n{lines:#?}"
    );
    assert!(
        stderr.contains("minted by more than one dataset")
            && stderr.contains("chateauMorgon")
            && stderr.contains("wine_instances.yaml")
            && stderr.contains("wine_instances_second_dataset.yaml"),
        "the collision names the id and both files; got: {stderr}"
    );
    assert!(
        out.status.success(),
        "sharing records across datasets can be deliberate, so it reports \
         rather than fails; stderr: {stderr}"
    );
}

#[test]
fn verify_reports_an_entity_two_scoped_datasets_each_defined() {
    // Scoping's inverse hazard: `aws` should have been one shared record, so
    // the two estates now hold two distinct providers. The collision check
    // cannot see this — after scoping there is no collision left to find.
    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "verify",
            "--schema",
            "tests/fixtures/scoped_estate.yaml",
            "--data",
            "tests/fixtures/two_root_split_acme.yaml",
            "--data",
            "tests/fixtures/two_root_split_contoso.yaml",
        ])
        .output()
        .expect("run panschema");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "a split is reported, not fatal");
    assert!(
        stderr.contains("`aws`") && stderr.contains("defined identically"),
        "the shared provider each estate defined locally is reported; got: {stderr}"
    );
    assert!(
        !stderr.contains("`api-gateway`"),
        "but the services that genuinely differ are not — warning about those \
         would fire on every separation scoping got right; got: {stderr}"
    );
}

#[test]
fn rendered_docs_carry_scoped_and_shared_iris_side_by_side() {
    // The consumer shape: one page holding a scoped estate and the shared
    // catalogue it references. The estate's record must be scoped under its
    // root, the shared record must not be, and the estate's reference must
    // resolve to the IRI the catalogue actually mints.
    let scratch = tempfile::tempdir().expect("tempdir");
    let dir = scratch.path();
    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "generate",
            "--schema",
            "tests/fixtures/two_root_estate.yaml",
            "--instances",
            "tests/fixtures/two_root_estate_data.yaml",
            "--instances",
            "tests/fixtures/two_root_shared_data.yaml",
            "--output",
            dir.to_str().unwrap(),
        ])
        .output()
        .expect("run panschema");
    assert!(
        out.status.success(),
        "generation should succeed; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let html = fs::read_to_string(dir.join("index.html")).expect("rendered page");
    assert!(
        html.contains("https://example.org/estate/acme/api-gateway"),
        "the estate's record renders scoped under its root"
    );
    assert!(
        html.contains("https://example.org/catalog/aws"),
        "the shared record renders in the shared namespace, unscoped"
    );
    assert!(
        !html.contains("estate/acme/catalog"),
        "and the CURIE-named shared record is never nested under a scope"
    );
}

#[test]
fn verify_names_the_root_each_dataset_was_read_against() {
    // Both roots declare `id` and `name`, so only the collections decide. A
    // wrong-root read would conform vacuously with zero records, which is why
    // the reading and the count are on the success line.
    for (data, expected_root, records) in [
        (
            "two_root_catalog_data.yaml",
            "ProviderCatalog",
            "2 record(s)",
        ),
        ("two_root_estate_data.yaml", "Enterprise", "2 record(s)"),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
            .args([
                "verify",
                "--schema",
                "tests/fixtures/two_root_estate.yaml",
                "--data",
                &format!("tests/fixtures/{data}"),
            ])
            .output()
            .expect("run panschema");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "{data} should conform; stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            stdout.contains(expected_root) && stdout.contains(records),
            "{data} must report its root and record count; got: {stdout}"
        );
    }
}

#[test]
fn a_single_data_file_reports_no_collisions() {
    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "verify",
            "--schema",
            "tests/fixtures/wine_catalog.yaml",
            "--data",
            "tests/fixtures/wine_instances.yaml",
        ])
        .output()
        .expect("run panschema");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("minted by more than one dataset"),
        "one dataset can collide with nothing; got: {stderr}"
    );
    assert!(out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("conforms to"),
        "and the single-file report is unchanged"
    );
}

#[test]
fn cross_graph_reference_verifies_clean_and_is_summarized() {
    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "verify",
            "--schema",
            "tests/fixtures/wine_catalog.yaml",
            "--data",
            "tests/fixtures/wine_instances_cross_graph.yaml",
        ])
        .output()
        .expect("run panschema");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "a reference into another graph is not a violation; stderr: {stderr}"
    );
    assert!(
        !stderr.contains("names no instance"),
        "and must not be reported as dangling; got: {stderr}"
    );
    assert!(
        stderr.contains("cross-graph reference(s)") && stderr.contains("wine:morgonEstateGlobal"),
        "but it must be summarised, naming its target; got: {stderr}"
    );
}

#[test]
fn the_outbound_note_lists_five_references_unless_verbose() {
    let scratch = tempfile::tempdir().expect("tempdir");
    let data = scratch.path().join("many-outbound.yaml");
    let wines: String = (0..7)
        .map(|i| {
            format!("  - {{id: w{i}, name: W{i}, color: red, produced_by: 'wine:estate{i}'}}\n")
        })
        .collect();
    fs::write(&data, format!("wines:\n{wines}")).unwrap();
    let data = data.to_str().unwrap();
    let ttl = scratch.path().join("out.ttl");
    let ttl = ttl.to_str().unwrap();
    let schema = "tests/fixtures/wine_catalog.yaml";
    let runs: [(&str, Vec<&str>); 2] = [
        ("verify", vec!["verify", "--schema", schema, "--data", data]),
        (
            "generate",
            vec![
                "generate",
                "-s",
                schema,
                "--instances",
                data,
                "-f",
                "ttl",
                "-o",
                ttl,
            ],
        ),
    ];
    for (command, args) in runs {
        let brief = Command::new(env!("CARGO_BIN_EXE_panschema"))
            .args(&args)
            .output()
            .expect("run panschema");
        let stderr = String::from_utf8_lossy(&brief.stderr);
        assert!(brief.status.success(), "{command}: {stderr}");
        assert!(
            stderr.contains("7 cross-graph reference(s)"),
            "{command} counts every outbound reference; got:\n{stderr}"
        );
        for listed in 0..5 {
            assert!(
                stderr.contains(&format!("`wine:estate{listed}`")),
                "{command} lists the first five; estate{listed} missing from:\n{stderr}"
            );
        }
        for unlisted in 5..7 {
            assert!(
                !stderr.contains(&format!("`wine:estate{unlisted}`")),
                "{command} lists only five by default; estate{unlisted} in:\n{stderr}"
            );
        }
        assert!(
            stderr.contains("… and 2 more") && stderr.contains("--verbose"),
            "{command} counts the rest and names the flag that lists them; got:\n{stderr}"
        );

        let verbose = Command::new(env!("CARGO_BIN_EXE_panschema"))
            .args(&args)
            .arg("--verbose")
            .output()
            .expect("run panschema");
        let stderr = String::from_utf8_lossy(&verbose.stderr);
        assert!(verbose.status.success(), "{command} --verbose: {stderr}");
        for every in 0..7 {
            assert!(
                stderr.contains(&format!("`wine:estate{every}`")),
                "{command} --verbose lists every reference; estate{every} missing from:\n{stderr}"
            );
        }
        assert!(
            !stderr.contains("… and"),
            "{command} --verbose leaves nothing to count; got:\n{stderr}"
        );
    }
}

#[test]
fn dangling_instance_reference_warns_and_fails_under_strict() {
    let scratch = tempfile::tempdir().expect("tempdir");
    let dir = scratch.path();

    // A wine references a winery the data file doesn't define. Without
    // --strict, generation succeeds but warns, naming the dangling reference.
    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "generate",
            "--schema",
            "tests/fixtures/wine_catalog.yaml",
            "--instances",
            "tests/fixtures/wine_instances_dangling.yaml",
            "--output",
            dir.to_str().unwrap(),
        ])
        .output()
        .expect("run panschema");
    assert!(out.status.success(), "non-strict generation should succeed");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("ghostWinery") && stderr.contains("names no instance"),
        "the dangling instance reference should warn, naming the missing id; got: {stderr}"
    );

    // Under --strict the same dangling reference is a hard failure.
    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "generate",
            "--schema",
            "tests/fixtures/wine_catalog.yaml",
            "--instances",
            "tests/fixtures/wine_instances_dangling.yaml",
            "--output",
            dir.to_str().unwrap(),
            "--strict",
        ])
        .output()
        .expect("run panschema");
    assert_eq!(
        out.status.code(),
        FOUND,
        "--strict must fail on a dangling instance reference"
    );
}

// ========== RDF Format Integration Tests ==========

#[test]
fn instance_graph_json_renders_the_abox_as_its_own_artifact() {
    // One invocation, one named artifact (the pandoc model): the instance
    // graph has its own format id, and --output names exactly the file
    // produced — instance-kinded, nodes carrying the same minted IRIs the
    // RDF A-box uses.
    let scratch = tempfile::tempdir().expect("tempdir");
    let out_file = scratch.path().join("instancegraph.json");
    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "generate",
            "--schema",
            "tests/fixtures/wine_catalog.yaml",
            "--instances",
            "tests/fixtures/wine_instances.yaml",
            "--format",
            "instance-graph-json",
            "--output",
            out_file.to_str().unwrap(),
        ])
        .output()
        .expect("run panschema");
    assert!(
        output.status.success(),
        "instance-graph-json should succeed; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let instance_doc: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out_file).expect("read instance doc"))
            .expect("parse instance doc");
    assert_eq!(instance_doc["graph_kind"], "instance");
    assert_eq!(instance_doc["format_version"], "1.2");
    let uris: Vec<&str> = instance_doc["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|n| n["uri"].as_str())
        .collect();
    assert!(
        uris.contains(&"https://example.org/wine/chateauMorgon"),
        "instance nodes should carry minted IRIs; got: {uris:?}"
    );
}

#[test]
fn graph_json_stays_a_single_schema_document() {
    // The schema graph keeps its format id and single-document output —
    // supplying --instances doesn't graft an A-box onto it.
    let scratch = tempfile::tempdir().expect("tempdir");
    let out_file = scratch.path().join("graphjson_plain.json");
    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "generate",
            "--schema",
            "tests/fixtures/wine_catalog.yaml",
            "--instances",
            "tests/fixtures/wine_instances.yaml",
            "--format",
            "graph-json",
            "--output",
            out_file.to_str().unwrap(),
        ])
        .output()
        .expect("run panschema");
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("ignored for format `graph-json`"),
        "graph-json should warn that --instances is ignored; got: {stderr}"
    );
    let schema_doc: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out_file).expect("read")).expect("parse");
    assert_eq!(schema_doc["graph_kind"], "schema");
    assert!(
        schema_doc["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|n| n["node_type"] != "individual"),
        "the schema document must stay T-box-only"
    );
}

#[test]
fn rdf_family_with_instances_emits_the_abox() {
    // Every RDF-family format accepts --instances and carries the A-box:
    // the minted individual IRI appears in each serialization, so a triple
    // store loading any of them sees the same knowledge graph.
    let scratch = tempfile::tempdir().expect("tempdir");
    for format in ["ttl", "jsonld", "rdfxml", "ntriples"] {
        let out_file = scratch.path().join(format!("abox.{format}"));
        let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
            .args([
                "generate",
                "--schema",
                "tests/fixtures/wine_catalog.yaml",
                "--instances",
                "tests/fixtures/wine_instances.yaml",
                "--format",
                format,
                "--output",
                out_file.to_str().unwrap(),
            ])
            .output()
            .expect("run panschema");
        assert!(
            output.status.success(),
            "generate --format {format} with instances should succeed; stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let content = fs::read_to_string(&out_file).expect("read output");
        // Pretty TTL compacts the IRI to its CURIE form via the prefix map;
        // the other serializations carry it absolute.
        assert!(
            content.contains("https://example.org/wine/chateauMorgon")
                || content.contains("wine:chateauMorgon"),
            "{format} output should carry the minted individual IRI; got:\n{}",
            &content[..content.len().min(800)]
        );
    }
}

#[test]
fn rdf_with_dangling_instance_reference_fails_under_strict() {
    let scratch = tempfile::tempdir().expect("tempdir");
    let out_file = scratch.path().join("abox_dangling.ttl");
    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "generate",
            "--schema",
            "tests/fixtures/wine_catalog.yaml",
            "--instances",
            "tests/fixtures/wine_instances_dangling.yaml",
            "--format",
            "ttl",
            "--strict",
            "--output",
            out_file.to_str().unwrap(),
        ])
        .output()
        .expect("run panschema");
    assert_eq!(
        output.status.code(),
        FOUND,
        "a dangling instance reference must fail the build under --strict"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("ghostWinery")
            && stderr.contains("produced_by")
            && stderr.contains("names no instance"),
        "stderr should name the referring slot and the missing target; got: {stderr}"
    );
}

#[test]
fn generates_jsonld_via_cli() {
    let scratch = tempfile::tempdir().expect("tempdir");
    let output_dir = scratch.path();

    let output_path = output_dir.join("output.jsonld");

    let status = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "generate",
            "--schema",
            "tests/fixtures/reference.ttl",
            "--output",
            output_path.to_str().unwrap(),
            "--format",
            "jsonld",
        ])
        .status()
        .expect("Failed to execute panschema");

    assert!(status.success(), "panschema exited with error");
    assert!(output_path.exists(), "JSON-LD file was not generated");

    let content = fs::read_to_string(&output_path).expect("Failed to read JSON-LD");

    // Verify it's valid JSON-LD with expected content
    // Note: sophia produces expanded JSON-LD without @context, using full IRIs
    assert!(content.contains("@id"), "Missing @id in JSON-LD");
    assert!(content.contains("@type"), "Missing @type in JSON-LD");
    assert!(
        content.contains("http://example.org/panschema/reference"),
        "Missing ontology IRI in JSON-LD"
    );
}

#[test]
fn generates_rdfxml_via_cli() {
    let scratch = tempfile::tempdir().expect("tempdir");
    let output_dir = scratch.path();

    let output_path = output_dir.join("output.rdf");

    let status = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "generate",
            "--schema",
            "tests/fixtures/reference.ttl",
            "--output",
            output_path.to_str().unwrap(),
            "--format",
            "rdfxml",
        ])
        .status()
        .expect("Failed to execute panschema");

    assert!(status.success(), "panschema exited with error");
    assert!(output_path.exists(), "RDF/XML file was not generated");

    let content = fs::read_to_string(&output_path).expect("Failed to read RDF/XML");

    // Verify it's valid RDF/XML with expected content
    assert!(
        content.contains("rdf:RDF") || content.contains("<RDF"),
        "Missing rdf:RDF root element"
    );
    assert!(
        content.contains("http://example.org/panschema/reference"),
        "Missing ontology IRI in RDF/XML"
    );
}

#[test]
fn generates_ntriples_via_cli() {
    let scratch = tempfile::tempdir().expect("tempdir");
    let output_dir = scratch.path();

    let output_path = output_dir.join("output.nt");

    let status = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "generate",
            "--schema",
            "tests/fixtures/reference.ttl",
            "--output",
            output_path.to_str().unwrap(),
            "--format",
            "ntriples",
        ])
        .status()
        .expect("Failed to execute panschema");

    assert!(status.success(), "panschema exited with error");
    assert!(output_path.exists(), "N-Triples file was not generated");

    let content = fs::read_to_string(&output_path).expect("Failed to read N-Triples");

    // Verify it contains N-Triples format (full URIs, no prefixes)
    assert!(
        content.contains("<http://example.org/panschema/reference>"),
        "Missing ontology IRI in N-Triples"
    );
    assert!(
        content.contains("<http://www.w3.org/2002/07/owl#Ontology>"),
        "Missing owl:Ontology type in N-Triples"
    );
}

#[test]
fn all_rdf_formats_produce_equivalent_content() {
    use panschema::io::FormatRegistry;
    use std::path::PathBuf;

    let input_path = PathBuf::from("tests/fixtures/reference.ttl");
    let scratch = tempfile::tempdir().expect("tempdir");
    let output_dir = scratch.path();

    let registry = FormatRegistry::with_defaults();

    // Read the reference ontology
    let reader = registry
        .reader_for_path(&input_path)
        .expect("Should find TTL reader");
    let schema = reader.read(&input_path).expect("Should parse TTL file");

    // Write to all RDF formats
    let formats = vec![
        ("ttl", output_dir.join("output.ttl")),
        ("jsonld", output_dir.join("output.jsonld")),
        ("rdfxml", output_dir.join("output.rdf")),
        ("ntriples", output_dir.join("output.nt")),
    ];

    for (format, path) in &formats {
        let writer = registry
            .writer_for_format(format)
            .unwrap_or_else(|| panic!("Should find {} writer", format));
        writer
            .write(&schema, path)
            .unwrap_or_else(|_| panic!("Should write {} file", format));
        assert!(path.exists(), "{} file should exist", format);
    }

    // Read all files and verify they contain the same key data
    let ttl_content = fs::read_to_string(&formats[0].1).expect("Failed to read TTL");
    let jsonld_content = fs::read_to_string(&formats[1].1).expect("Failed to read JSON-LD");
    let rdfxml_content = fs::read_to_string(&formats[2].1).expect("Failed to read RDF/XML");
    let nt_content = fs::read_to_string(&formats[3].1).expect("Failed to read N-Triples");

    // All formats should contain the ontology IRI
    let ontology_iri = "http://example.org/panschema/reference";
    assert!(
        ttl_content.contains(ontology_iri),
        "TTL missing ontology IRI"
    );
    assert!(
        jsonld_content.contains(ontology_iri),
        "JSON-LD missing ontology IRI"
    );
    assert!(
        rdfxml_content.contains(ontology_iri),
        "RDF/XML missing ontology IRI"
    );
    assert!(
        nt_content.contains(&format!("<{}>", ontology_iri)),
        "N-Triples missing ontology IRI"
    );

    // All formats should reference the Animal class
    let animal_uri = "http://example.org/panschema/reference#Animal";
    assert!(ttl_content.contains(animal_uri), "TTL missing Animal class");
    assert!(
        jsonld_content.contains(animal_uri),
        "JSON-LD missing Animal class"
    );
    assert!(
        rdfxml_content.contains(animal_uri),
        "RDF/XML missing Animal class"
    );
    assert!(
        nt_content.contains(&format!("<{}>", animal_uri)),
        "N-Triples missing Animal class"
    );
}

/// `panschema generate` (no --schema) discovers a `panschema.toml`, walks
/// `[schemas]`, and runs the HtmlWriter according to `[generate.<name>]`.
#[test]
fn manifest_driven_generate_runs_html_writer_for_path_source() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();

    // Place a v0.3 package (publish.toml + schema) at consumer/sample-pkg/.
    write_sample_pkg(consumer, "sample-pkg");

    // Write the manifest.
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
sample_schema = { path = "./sample-pkg" }

[generate.sample_schema]
html = "docs/"
"#,
    )
    .expect("write manifest");

    // Run `panschema generate` from the consumer dir (no --schema).
    let status = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("generate")
        .current_dir(consumer)
        .status()
        .expect("Failed to execute panschema");
    assert!(status.success(), "panschema exited with error");

    // Output should land at consumer/docs/index.html (relative to the manifest).
    let index = consumer.join("docs").join("index.html");
    assert!(
        index.exists(),
        "expected manifest-driven generate to write {}",
        index.display()
    );

    let html = fs::read_to_string(&index).expect("read index.html");
    assert!(
        html.contains("Sample LinkML Schema"),
        "Missing schema title from manifest-generated HTML"
    );

    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
sample_schema = { path = "./sample-pkg" }

[generate.sample_schema]
html = "docs/"
html_page_layout = "instances-first"
html_schema_sections = false
"#,
    )
    .expect("write manifest");
    let status = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("generate")
        .current_dir(consumer)
        .status()
        .expect("Failed to execute panschema");
    assert!(status.success(), "composed generate exited with error");
    let html = fs::read_to_string(&index).expect("read index.html");
    assert!(
        !html.contains(r#"<section id="classes""#),
        "html_schema_sections = false omits the schema reference"
    );

    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
sample_schema = { path = "./sample-pkg" }

[generate.sample_schema]
html = "docs/"
html_page_layout = "sideways"
"#,
    )
    .expect("write manifest");
    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("generate")
        .current_dir(consumer)
        .output()
        .expect("Failed to execute panschema");
    assert_eq!(
        output.status.code(),
        COULD_NOT_RUN,
        "an unknown layout must fail"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("sideways") && stderr.contains("instances-first"),
        "the error names the offending and accepted values; got: {stderr}"
    );
}

/// A repository that authors *data* against a schema published elsewhere: the
/// schema arrives through `[schemas]`, the A-boxes are local, and
/// `[generate.<name>].instances` renders the imported schema's docs featuring
/// them (ADR-009 decision 6).
#[test]
fn manifest_instances_render_the_local_a_boxes_with_the_imported_schema() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();

    // The schema is a dependency package, not a local file.
    let pkg = consumer.join("wine-pkg");
    fs::create_dir_all(&pkg).expect("mkdir pkg");
    fs::copy(
        "tests/fixtures/wine_catalog.yaml",
        pkg.join("wine_catalog.yaml"),
    )
    .expect("copy schema");
    fs::write(
        pkg.join("panschema-publish.toml"),
        publish_toml("wine", "1.0.0", "wine_catalog.yaml"),
    )
    .expect("write publish toml");

    // The data is this repository's own.
    let data = consumer.join("data");
    fs::create_dir_all(&data).expect("mkdir data");
    fs::copy(
        "tests/fixtures/wine_instances_preview.yaml",
        data.join("preview.yaml"),
    )
    .expect("copy preview");
    fs::copy(
        "tests/fixtures/wine_instances.yaml",
        data.join("catalog.yaml"),
    )
    .expect("copy catalog");

    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
wine = { path = "./wine-pkg" }

[generate.wine]
html = "site/"
instances = ["data/preview.yaml", "data/catalog.yaml"]
"#,
    )
    .expect("write manifest");

    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("generate")
        .current_dir(consumer)
        .output()
        .expect("run panschema");
    assert!(
        out.status.success(),
        "manifest-driven generate failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let html = fs::read_to_string(consumer.join("site").join("index.html")).expect("read index");
    assert!(
        html.contains(r#"role="tablist""#),
        "both declared A-boxes should sit behind the selector"
    );
    assert!(
        html.contains(">preview") && html.contains(">catalog"),
        "each dataset is labelled by its file stem; got a page without both"
    );
    assert!(
        html.contains("Preview Pinot") && html.contains("Château Morgon"),
        "individuals from both local A-boxes must render"
    );
    assert!(
        html.contains(r#"data-instance-dataset="1" hidden>"#),
        "the first declared dataset opens"
    );
}

/// `resolve_against` closes the cross-graph loop inside one manifest: a
/// benchmark entry's external references must equal IRIs the sibling
/// entry's datasets mint. Resolving references get a counting note; an
/// unresolved one warns and, under `--strict`, fails the run; a sibling
/// that isn't a `[schemas]` entry is a configuration error.
#[test]
fn manifest_resolve_against_checks_cross_graph_references() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();

    let catalog_pkg = consumer.join("catalog-pkg");
    write_pkg(
        &catalog_pkg,
        "catalog",
        "1.0.0",
        "catalog.yaml",
        "id: https://example.org/catalog\nname: catalog\ndefault_prefix: cat\nprefixes:\n  cat: https://example.org/catalog/\nclasses:\n  Estate:\n    tree_root: true\n    slots: [id, providers]\n  Provider:\n    slots: [id]\nslots:\n  id: {identifier: true}\n  providers: {range: Provider, multivalued: true, inlined_as_list: true}\n",
    );

    let bench_pkg = consumer.join("bench-pkg");
    write_pkg(
        &bench_pkg,
        "bench",
        "1.0.0",
        "bench.yaml",
        UNION_BENCH_SCHEMA,
    );

    fs::write(
        consumer.join("catalog-data.yaml"),
        "id: est1\nproviders:\n  - {id: aws}\n",
    )
    .unwrap();
    // Two references into the sibling's namespace, one deliberately
    // outside every declared graph: the outsider must stay unchecked
    // rather than failing the run.
    fs::write(
        consumer.join("bench-data.yaml"),
        "id: b1\nanchors:\n  - cat:aws\n  - https://example.org/catalog/est1\n  - https://schema.org/Thing\n",
    )
    .unwrap();
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
catalog = { path = "./catalog-pkg" }
bench = { path = "./bench-pkg" }

[generate.catalog]
ttl = "catalog.ttl"
instances = ["catalog-data.yaml"]

[generate.bench]
ttl = "bench.ttl"
instances = ["bench-data.yaml"]

[check.bench]
resolve_against = ["catalog"]
"#,
    )
    .unwrap();

    let run = |extra: &[&str]| {
        let mut args = vec!["generate"];
        args.extend_from_slice(extra);
        Command::new(env!("CARGO_BIN_EXE_panschema"))
            .args(&args)
            .current_dir(consumer)
            .output()
            .expect("run panschema")
    };

    let ok = run(&["--strict"]);
    assert!(
        ok.status.success(),
        "resolving references pass even under --strict: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    assert!(
        String::from_utf8_lossy(&ok.stderr)
            .contains("2 of 2 cross-graph reference(s) into `catalog` namespace(s) resolve"),
        "the note counts only sibling-namespace references; got:\n{}",
        String::from_utf8_lossy(&ok.stderr)
    );

    // A reference the sibling doesn't mint: warned, then refused under
    // --strict.
    fs::write(
        consumer.join("bench-data.yaml"),
        "id: b1\nanchors:\n  - https://example.org/catalog/nope\n",
    )
    .unwrap();
    let lax = run(&[]);
    assert!(
        lax.status.success(),
        "without --strict an unresolved reference is a warning: {}",
        String::from_utf8_lossy(&lax.stderr)
    );
    let lax_err = String::from_utf8_lossy(&lax.stderr);
    assert!(
        lax_err.contains("no resolve-against dataset mints")
            && lax_err.contains("0 of 1 cross-graph reference(s)"),
        "the warning names the failure and the note still counts; got:\n{lax_err}"
    );
    let strict = run(&["--strict"]);
    assert_eq!(
        strict.status.code(),
        FOUND,
        "--strict must fail on an unresolved cross-graph reference"
    );
    assert!(
        String::from_utf8_lossy(&strict.stderr).contains("do not resolve against"),
        "got:\n{}",
        String::from_utf8_lossy(&strict.stderr)
    );

    // A sibling declared in [schemas] but carrying no [generate] block is
    // a data state, not a config error: the run says why nothing can
    // resolve and proceeds (strict still fails on the unresolved refs).
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
catalog = { path = "./catalog-pkg" }
bench = { path = "./bench-pkg" }

[generate.bench]
ttl = "bench.ttl"
instances = ["bench-data.yaml"]

[check.bench]
resolve_against = ["catalog"]
"#,
    )
    .unwrap();
    let scaffolded = run(&[]);
    assert!(
        scaffolded.status.success(),
        "a dataset-less sibling must not block the manifest without --strict: {}",
        String::from_utf8_lossy(&scaffolded.stderr)
    );
    assert!(
        String::from_utf8_lossy(&scaffolded.stderr)
            .contains("resolve_against `catalog` declares no datasets"),
        "the note names the dataset-less sibling; got:\n{}",
        String::from_utf8_lossy(&scaffolded.stderr)
    );
    let lines = json_lines(&run_in(consumer, &["verify", "--message-format", "json"]));
    assert!(
        lines
            .iter()
            .any(|line| line["kind"] == "check/sibling-declares-no-datasets"
                && line["level"] == "note"
                && line["entry"] == "bench"),
        "the dataset-less sibling is a note under the entry that resolves against it; \
         got:\n{lines:#?}"
    );

    // An entry resolving against itself is a configuration error.
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
bench = { path = "./bench-pkg" }

[generate.bench]
ttl = "bench.ttl"
instances = ["bench-data.yaml"]

[check.bench]
resolve_against = ["bench"]
"#,
    )
    .unwrap();
    let self_ref = run(&[]);
    assert_eq!(
        self_ref.status.code(),
        COULD_NOT_RUN,
        "resolve_against naming the entry itself is an error"
    );
    assert!(
        String::from_utf8_lossy(&self_ref.stderr).contains("names the entry itself"),
        "got:\n{}",
        String::from_utf8_lossy(&self_ref.stderr)
    );

    // A sibling that isn't declared at all is a configuration error.
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
bench = { path = "./bench-pkg" }

[generate.bench]
ttl = "bench.ttl"
instances = ["bench-data.yaml"]

[check.bench]
resolve_against = ["ghost"]
"#,
    )
    .unwrap();
    let misconfigured = run(&[]);
    assert_eq!(
        misconfigured.status.code(),
        COULD_NOT_RUN,
        "an unknown resolve_against target is an error"
    );
    assert!(
        String::from_utf8_lossy(&misconfigured.stderr).contains("not a [schemas] entry"),
        "got:\n{}",
        String::from_utf8_lossy(&misconfigured.stderr)
    );
}

const UNION_CATALOG_SCHEMA: &str = "id: https://example.org/catalog\nname: catalog\ndefault_prefix: cat\nprefixes:\n  cat: https://example.org/catalog/\nclasses:\n  Estate:\n    tree_root: true\n    slots: [id, providers]\n  Provider:\n    slots: [id, weight]\nslots:\n  id: {identifier: true}\n  weight: {range: integer}\n  providers: {range: Provider, multivalued: true, inlined_as_list: true}\n";

const UNION_BENCH_SCHEMA: &str = "id: https://example.org/bench\nname: bench\ndefault_prefix: bench\nprefixes:\n  bench: https://example.org/bench/\n  cat: https://example.org/catalog/\nclasses:\n  Bench:\n    tree_root: true\n    slots: [id, anchors]\n  DomainRecord:\n    slots: [id]\nslots:\n  id: {identifier: true}\n  anchors: {range: DomainRecord, multivalued: true}\n";

fn run_in(consumer: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args(args)
        .current_dir(consumer)
        .output()
        .expect("run panschema")
}

/// Every line `--message-format json` wrote to stdout, each parsed as one
/// JSON object; a line that is not one fails the test.
fn json_lines(out: &std::process::Output) -> Vec<serde_json::Value> {
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|line| {
            serde_json::from_str(line)
                .unwrap_or_else(|e| panic!("stdout carries a line that is not JSON ({e}): {line}"))
        })
        .collect()
}

fn stderr_of(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// The finding objects among `lines`, as (kind, level) pairs.
fn kinds_and_levels(lines: &[serde_json::Value]) -> Vec<(String, String)> {
    lines
        .iter()
        .filter(|line| line["reason"] == "finding")
        .map(|line| {
            (
                line["kind"].as_str().unwrap_or_default().to_string(),
                line["level"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect()
}

/// The objects among `lines` that say what a data file was read as.
fn dataset_reads(lines: &[serde_json::Value]) -> Vec<serde_json::Value> {
    lines
        .iter()
        .filter(|line| line["reason"] == "dataset-read")
        .cloned()
        .collect()
}

/// `[check.<name>].instances` and `[generate.<name>].instances` are a
/// union everywhere: conformance covers both lists, and a sibling's
/// minted universe spans everything it declares.
#[test]
fn check_and_generate_instance_lists_are_a_union() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    write_pkg(
        &consumer.join("catalog-pkg"),
        "catalog",
        "1.0.0",
        "catalog.yaml",
        UNION_CATALOG_SCHEMA,
    );
    write_pkg(
        &consumer.join("bench-pkg"),
        "bench",
        "1.0.0",
        "bench.yaml",
        UNION_BENCH_SCHEMA,
    );
    // The generate-listed dataset carries the violation and mints the
    // referenced record; the check-listed one is clean.
    fs::write(
        consumer.join("full.yaml"),
        "id: est1\nproviders:\n  - {id: aws, weight: heavy}\n",
    )
    .unwrap();
    fs::write(
        consumer.join("extra.yaml"),
        "id: est2\nproviders:\n  - {id: gcp}\n",
    )
    .unwrap();
    fs::write(
        consumer.join("bench-data.yaml"),
        "id: b1\nanchors:\n  - cat:aws\n",
    )
    .unwrap();
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
catalog = { path = "./catalog-pkg" }
bench = { path = "./bench-pkg" }

[generate.catalog]
instances = ["full.yaml"]

[check.catalog]
instances = ["extra.yaml"]

[check.bench]
instances = ["bench-data.yaml"]
resolve_against = ["catalog"]
"#,
    )
    .unwrap();
    let out = run_in(consumer, &["verify"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("weight") && stderr.contains("expects an integer"),
        "the generate-listed dataset is conformance-checked too; got:\n{stderr}"
    );
    assert!(
        stderr.contains("1 of 1 cross-graph reference(s) into `catalog` namespace(s) resolve"),
        "the sibling's minted universe includes its generate-listed dataset; got:\n{stderr}"
    );
}

/// `generate --strict` checks at least what it ships: a `[check]` list
/// cannot narrow the gate below the `[generate]` datasets.
#[test]
fn generate_strict_checks_what_it_ships() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    write_pkg(
        &consumer.join("catalog-pkg"),
        "catalog",
        "1.0.0",
        "catalog.yaml",
        UNION_CATALOG_SCHEMA,
    );
    write_pkg(
        &consumer.join("bench-pkg"),
        "bench",
        "1.0.0",
        "bench.yaml",
        UNION_BENCH_SCHEMA,
    );
    fs::write(
        consumer.join("catalog-data.yaml"),
        "id: est1\nproviders:\n  - {id: aws}\n",
    )
    .unwrap();
    // The shipped dataset references a record no catalog dataset mints;
    // the check-listed one is clean.
    fs::write(
        consumer.join("ship.yaml"),
        "id: b1\nanchors:\n  - cat:ghost\n",
    )
    .unwrap();
    fs::write(
        consumer.join("curated.yaml"),
        "id: b2\nanchors:\n  - cat:aws\n",
    )
    .unwrap();
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
catalog = { path = "./catalog-pkg" }
bench = { path = "./bench-pkg" }

[generate.catalog]
instances = ["catalog-data.yaml"]

[generate.bench]
ttl = "bench.ttl"
instances = ["ship.yaml"]

[check.bench]
instances = ["curated.yaml"]
resolve_against = ["catalog"]
"#,
    )
    .unwrap();
    let out = run_in(consumer, &["generate", "--strict"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        (out.status.code(), stderr.contains("cat:ghost")),
        (FOUND, true),
        "the shipped dataset's dangling cross-graph reference must fail the gate; got:\n{stderr}"
    );
}

/// A `[check]`-only dataset is verified, never shipped. `generate` hands
/// every writer only the datasets `[generate]` declares, so a single-graph
/// format still takes one and the published page carries no dataset the
/// author listed only to check. It still checks the rest: a violation
/// there warns, `generate --strict` refuses it as `verify --strict` does,
/// and `verify` reports it.
#[test]
fn a_check_only_dataset_is_verified_but_not_shipped() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    write_pkg(
        &consumer.join("catalog-pkg"),
        "catalog",
        "1.0.0",
        "catalog.yaml",
        UNION_CATALOG_SCHEMA,
    );
    fs::write(
        consumer.join("shipped.yaml"),
        "id: est-shipped\nproviders:\n  - {id: prov-shipped, weight: 1}\n",
    )
    .unwrap();
    fs::write(
        consumer.join("checked.yaml"),
        "id: est-checked\nproviders:\n  - {id: prov-checked, weight: heavy}\n",
    )
    .unwrap();
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
catalog = { path = "./catalog-pkg" }

[generate.catalog]
ttl = "catalog.ttl"
html = "docs"
instances = ["shipped.yaml"]

[check.catalog]
instances = ["checked.yaml"]
"#,
    )
    .unwrap();

    let generated = run_in(consumer, &["generate"]);
    let stderr = String::from_utf8_lossy(&generated.stderr);
    assert!(
        generated.status.success(),
        "a check-only dataset does not reach the single-graph writer; got:\n{stderr}"
    );
    assert!(
        stderr.contains("prov-checked") && stderr.contains("expects an integer"),
        "generate still checks the check-only dataset and warns; got:\n{stderr}"
    );
    let ttl = fs::read_to_string(consumer.join("catalog.ttl")).expect("catalog.ttl written");
    let html = fs::read_to_string(consumer.join("docs/index.html")).expect("page written");
    for (output, body) in [("Turtle", &ttl), ("HTML", &html)] {
        assert!(
            body.contains("prov-shipped"),
            "{output} carries the generate-listed dataset"
        );
        assert!(
            !body.contains("prov-checked"),
            "{output} carries no record from the check-only dataset"
        );
    }

    let strict = run_in(consumer, &["generate", "--strict"]);
    let stderr = String::from_utf8_lossy(&strict.stderr);
    assert_eq!(
        (
            strict.status.code(),
            stderr.contains("instance-data violation")
        ),
        (FOUND, true),
        "generate --strict refuses what verify --strict would; got:\n{stderr}"
    );

    let verified = run_in(consumer, &["verify"]);
    let stderr = String::from_utf8_lossy(&verified.stderr);
    assert!(
        stderr.contains("prov-checked") && stderr.contains("expects an integer"),
        "verify still checks the check-only dataset; got:\n{stderr}"
    );
}

/// `generate --strict` refuses the schema-level findings `verify --strict`
/// does, even for an entry no writer would load the schema for.
#[test]
fn generate_strict_refuses_schema_findings_for_an_entry_without_writers() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    write_pkg(
        &consumer.join("orders-pkg"),
        "orders",
        "1.0.0",
        "orders.yaml",
        "id: https://example.org/orders\nname: orders\ndefault_prefix: ord\nprefixes:\n  ord: https://example.org/orders/\nclasses:\n  Book:\n    tree_root: true\n    slots: [id, orders]\n  Order:\n    slots: [id, customer]\nslots:\n  id: {identifier: true}\n  orders: {range: Order, multivalued: true, inlined_as_list: true}\n  customer: {range: Customer}\n",
    );
    fs::write(consumer.join("orders.yaml"), "id: book1\n").unwrap();
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
orders = { path = "./orders-pkg" }

[generate.orders]
instances = ["orders.yaml"]
"#,
    )
    .unwrap();
    let verified = run_in(consumer, &["verify", "--strict"]);
    assert_eq!(
        verified.status.code(),
        FOUND,
        "the dangling range fails verify --strict; got:\n{}",
        String::from_utf8_lossy(&verified.stderr)
    );
    let generated = run_in(consumer, &["generate", "--strict"]);
    let stderr = String::from_utf8_lossy(&generated.stderr);
    assert_eq!(
        (
            generated.status.code(),
            stderr.contains("1 dangling reference(s)")
        ),
        (FOUND, true),
        "and generate --strict refuses it too; got:\n{stderr}"
    );
}

/// Whether a dataset is checked cannot depend on which outputs the entry
/// declares: one with only a Rust target reads no instance data, and its
/// datasets are verified all the same.
#[test]
fn generate_checks_datasets_an_entry_declares_whatever_its_outputs() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    write_pkg(
        &consumer.join("catalog-pkg"),
        "catalog",
        "1.0.0",
        "catalog.yaml",
        UNION_CATALOG_SCHEMA,
    );
    fs::write(
        consumer.join("data.yaml"),
        "id: est1\nproviders:\n  - {id: aws, weight: heavy}\n",
    )
    .unwrap();
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
catalog = { path = "./catalog-pkg" }

[generate.catalog]
rust = "catalog.rs"
instances = ["data.yaml"]
"#,
    )
    .unwrap();
    let lax = run_in(consumer, &["generate"]);
    let stderr = String::from_utf8_lossy(&lax.stderr);
    assert!(
        lax.status.success() && stderr.contains("expects an integer"),
        "generate warns on the dataset though no writer reads it; got:\n{stderr}"
    );
    let strict = run_in(consumer, &["generate", "--strict"]);
    let stderr = String::from_utf8_lossy(&strict.stderr);
    assert_eq!(
        (
            strict.status.code(),
            stderr.contains("instance-data violation")
        ),
        (FOUND, true),
        "and generate --strict refuses it, as verify --strict does; got:\n{stderr}"
    );
}

/// A schema's load warnings are reported once per entry, not once per
/// writer that renders it.
#[test]
fn a_schema_warning_is_reported_once_however_many_writers_render_it() {
    let tmp = tempfile::tempdir().expect("tempdir");
    write_pkg(
        tmp.path(),
        "w",
        "1.0.0",
        "w.yaml",
        "id: https://example.org/w\nname: w\nprefixes:\n  ex: https://example.org/w/\n\
         default_prefix: ex\nclasses:\n  status: {}\nenums:\n  Status: {}\n",
    );
    fs::write(
        tmp.path().join("panschema.toml"),
        "[schemas.w]\npath = \".\"\n\n[generate.w]\nshacl = \"w.shacl.ttl\"\n\
         json_schema = \"w.json\"\nttl = \"w.ttl\"\n",
    )
    .expect("write manifest");
    let out = run_generate_in(tmp.path());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        (out.status.success(), stderr.matches("mint one IRI").count()),
        (true, 1),
        "(succeeds, times the collision is reported); got:\n{stderr}"
    );
}

/// A dataset is reported once per run, not once per writer that reads it.
#[test]
fn generate_reports_each_dataset_once_however_many_writers_read_it() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    write_pkg(
        &consumer.join("catalog-pkg"),
        "catalog",
        "1.0.0",
        "catalog.yaml",
        UNION_CATALOG_SCHEMA,
    );
    fs::write(
        consumer.join("data.yaml"),
        "id: est1\nproviders:\n  - {id: aws, weight: heavy}\n",
    )
    .unwrap();
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
catalog = { path = "./catalog-pkg" }

[generate.catalog]
html = "docs"
ttl = "catalog.ttl"
jsonld = "catalog.jsonld"
instances = ["data.yaml"]
"#,
    )
    .unwrap();
    let out = run_in(consumer, &["generate"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "got:\n{stderr}");
    assert_eq!(
        stderr.matches("expects an integer").count(),
        1,
        "three writers read the dataset, one report of it; got:\n{stderr}"
    );
}

/// `generate --strict` names every finding of an entry in one failure, as
/// `verify --strict` does, rather than stopping at the first kind.
#[test]
fn generate_strict_reports_violations_and_unresolved_references_together() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    write_pkg(
        &consumer.join("catalog-pkg"),
        "catalog",
        "1.0.0",
        "catalog.yaml",
        UNION_CATALOG_SCHEMA,
    );
    write_pkg(
        &consumer.join("bench-pkg"),
        "bench",
        "1.0.0",
        "bench.yaml",
        UNION_BENCH_SCHEMA,
    );
    fs::write(
        consumer.join("catalog-data.yaml"),
        "id: est1\nproviders:\n  - {id: aws}\n",
    )
    .unwrap();
    fs::write(
        consumer.join("ship.yaml"),
        "id: b1\nanchors:\n  - cat:ghost\n",
    )
    .unwrap();
    // A top-level list is not a tree_root container, so it reads as a
    // violation rather than as data.
    fs::write(consumer.join("curated.yaml"), "- id: b2\n").unwrap();
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
catalog = { path = "./catalog-pkg" }
bench = { path = "./bench-pkg" }

[generate.catalog]
instances = ["catalog-data.yaml"]

[generate.bench]
ttl = "bench.ttl"
instances = ["ship.yaml"]

[check.bench]
instances = ["curated.yaml"]
resolve_against = ["catalog"]
"#,
    )
    .unwrap();
    let out = run_in(consumer, &["generate", "--strict"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let failure = stderr
        .lines()
        .find(|l| l.contains("failing because --strict is set"))
        .unwrap_or_else(|| panic!("generate --strict fails; got:\n{stderr}"));
    assert!(
        failure.contains("instance-data violation") && failure.contains("do not resolve"),
        "one failure names both kinds of finding; got: {failure}"
    );
}

/// A dataset that ingests nothing is a reported finding, not a vacuous
/// pass: manifest mode matches flag mode's refusal of non-mapping data.
#[test]
fn a_dataset_that_ingests_nothing_is_not_vacuously_clean() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    write_pkg(
        &consumer.join("catalog-pkg"),
        "catalog",
        "1.0.0",
        "catalog.yaml",
        UNION_CATALOG_SCHEMA,
    );
    fs::write(consumer.join("catalog-data.yaml"), "- id: aws\n").unwrap();
    fs::write(
        consumer.join("panschema.toml"),
        "[schemas]\ncatalog = { path = \"./catalog-pkg\" }\n\n[generate.catalog]\ninstances = [\"catalog-data.yaml\"]\n",
    )
    .unwrap();
    let warned = run_in(consumer, &["verify"]);
    assert!(
        String::from_utf8_lossy(&warned.stderr).contains("mapping"),
        "the non-mapping dataset is reported; got:\n{}",
        String::from_utf8_lossy(&warned.stderr)
    );
    let strict = run_in(consumer, &["verify", "--strict"]);
    assert_eq!(strict.status.code(), FOUND, "--strict fails on it");
}

/// `--strict` reports everything before failing: one entry's check
/// failure must not hide another entry's findings.
#[test]
fn strict_reports_all_entries_before_failing() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    write_pkg(
        &consumer.join("catalog-pkg"),
        "catalog",
        "1.0.0",
        "catalog.yaml",
        UNION_CATALOG_SCHEMA,
    );
    write_pkg(
        &consumer.join("bench-pkg"),
        "bench",
        "1.0.0",
        "bench.yaml",
        UNION_BENCH_SCHEMA,
    );
    // alpha (bench sorts first): a check failure. zeta (catalog): a
    // conformance violation.
    fs::write(
        consumer.join("bench-data.yaml"),
        "id: b1\nanchors:\n  - cat:ghost\n",
    )
    .unwrap();
    fs::write(
        consumer.join("catalog-data.yaml"),
        "id: est1\nproviders:\n  - {id: aws, weight: heavy}\n",
    )
    .unwrap();
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
bench = { path = "./bench-pkg" }
catalog = { path = "./catalog-pkg" }

[generate.catalog]
instances = ["catalog-data.yaml"]

[check.bench]
instances = ["bench-data.yaml"]
resolve_against = ["catalog"]
"#,
    )
    .unwrap();
    let strict = run_in(consumer, &["verify", "--strict"]);
    let stderr = String::from_utf8_lossy(&strict.stderr);
    assert_eq!(strict.status.code(), FOUND);
    assert!(
        stderr.contains("no resolve-against dataset mints")
            && stderr.contains("1 of 1 cross-graph reference(s) do not resolve against `catalog`"),
        "the unresolved reference and the strict summary are both reported; got:\n{stderr}"
    );
    assert!(
        stderr.contains("expects an integer"),
        "the later entry's conformance violation is reported too, not hidden \
         by the earlier check failure; got:\n{stderr}"
    );
}

/// A `[check.<name>]` naming no `[schemas]` entry is a configuration
/// error in both commands — the silent-no-op class the `[check]` section
/// exists to eliminate.
#[test]
fn an_orphan_check_entry_is_a_configuration_error() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    write_pkg(
        &consumer.join("catalog-pkg"),
        "catalog",
        "1.0.0",
        "catalog.yaml",
        UNION_CATALOG_SCHEMA,
    );
    fs::write(consumer.join("catalog-data.yaml"), "id: est1\n").unwrap();
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
catalog = { path = "./catalog-pkg" }

[generate.catalog]
ttl = "catalog.ttl"
instances = ["catalog-data.yaml"]

[check.bnech]
resolve_against = ["catalog"]
"#,
    )
    .unwrap();
    for args in [["verify"].as_slice(), ["generate"].as_slice()] {
        let out = run_in(consumer, args);
        assert_eq!(
            out.status.code(),
            COULD_NOT_RUN,
            "{args:?} accepts a check entry that nothing will ever run"
        );
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("bnech"),
            "{args:?} names the orphan; got:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// `generate`'s skip note for a check-only entry says where the policy
/// does run, so a generate-gated CI pipeline is not silently uncovered.
#[test]
fn generate_names_the_unrun_check_policy() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    write_pkg(
        &consumer.join("catalog-pkg"),
        "catalog",
        "1.0.0",
        "catalog.yaml",
        UNION_CATALOG_SCHEMA,
    );
    write_pkg(
        &consumer.join("bench-pkg"),
        "bench",
        "1.0.0",
        "bench.yaml",
        UNION_BENCH_SCHEMA,
    );
    fs::write(
        consumer.join("catalog-data.yaml"),
        "id: est1\nproviders:\n  - {id: aws}\n",
    )
    .unwrap();
    fs::write(
        consumer.join("bench-data.yaml"),
        "id: b1\nanchors:\n  - cat:aws\n",
    )
    .unwrap();
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
catalog = { path = "./catalog-pkg" }
bench = { path = "./bench-pkg" }

[generate.catalog]
ttl = "catalog.ttl"
instances = ["catalog-data.yaml"]

[check.bench]
instances = ["bench-data.yaml"]
resolve_against = ["catalog"]
"#,
    )
    .unwrap();
    let out = run_in(consumer, &["generate"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("[check.bench]") && stderr.contains("verify"),
        "the skip note points at the check policy's home; got:\n{stderr}"
    );
}

/// Bare `verify --strict` promotes the schema-level findings `generate
/// --strict` refuses — the check verb covers what the build verb would
/// reject.
#[test]
fn bare_verify_strict_promotes_schema_level_findings() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    write_pkg(
        &consumer.join("pkg"),
        "g",
        "1.0.0",
        "g.yaml",
        "id: https://example.org/g\nname: g\nclasses:\n  Thing:\n    is_a: Ghost\n    slots: [id]\nslots:\n  id: {identifier: true}\n",
    );
    fs::write(
        consumer.join("panschema.toml"),
        "[schemas]\ng = { path = \"./pkg\" }\n",
    )
    .unwrap();
    let warned = run_in(consumer, &["verify"]);
    assert!(
        warned.status.success(),
        "schema findings warn without --strict: {}",
        String::from_utf8_lossy(&warned.stderr)
    );
    let strict = run_in(consumer, &["verify", "--strict"]);
    assert_eq!(
        strict.status.code(),
        FOUND,
        "the dangling schema reference fails --strict; got:\n{}",
        String::from_utf8_lossy(&strict.stderr)
    );
}

/// Bare `verify` runs the cross-dataset overlap checks flag mode runs:
/// the same IRI minted by two declared datasets is reported.
#[test]
fn bare_verify_reports_cross_dataset_overlap() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    write_pkg(
        &consumer.join("catalog-pkg"),
        "catalog",
        "1.0.0",
        "catalog.yaml",
        UNION_CATALOG_SCHEMA,
    );
    fs::write(
        consumer.join("a.yaml"),
        "id: est1\nproviders:\n  - {id: aws}\n",
    )
    .unwrap();
    fs::write(
        consumer.join("b.yaml"),
        "id: est2\nproviders:\n  - {id: aws}\n",
    )
    .unwrap();
    fs::write(
        consumer.join("panschema.toml"),
        "[schemas]\ncatalog = { path = \"./catalog-pkg\" }\n\n[generate.catalog]\ninstances = [\"a.yaml\", \"b.yaml\"]\n",
    )
    .unwrap();
    let out = run_in(consumer, &["verify"]);
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("minted by more than one dataset"),
        "the overlap note flag mode prints appears in manifest mode too; got:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Bare `verify` reads the manifest and checks everything declared —
/// conformance, cross-graph resolution, stated absences — writing
/// nothing; `--strict` promotes the warnings.
#[test]
fn bare_verify_checks_the_whole_manifest() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();

    let catalog_pkg = consumer.join("catalog-pkg");
    write_pkg(
        &catalog_pkg,
        "catalog",
        "1.0.0",
        "catalog.yaml",
        "id: https://example.org/catalog\nname: catalog\ndefault_prefix: cat\nprefixes:\n  cat: https://example.org/catalog/\nclasses:\n  Estate:\n    tree_root: true\n    slots: [id, providers]\n  Provider:\n    slots: [id, weight, sponsor]\nslots:\n  id: {identifier: true}\n  weight: {range: integer}\n  sponsor: {range: Provider}\n  providers: {range: Provider, multivalued: true, inlined_as_list: true}\n",
    );

    let bench_pkg = consumer.join("bench-pkg");
    write_pkg(
        &bench_pkg,
        "bench",
        "1.0.0",
        "bench.yaml",
        "id: https://example.org/bench\nname: bench\ndefault_prefix: bench\nprefixes:\n  bench: https://example.org/bench/\n  cat: https://example.org/catalog/\nclasses:\n  Bench:\n    tree_root: true\n    slots: [id, unconnected]\n  DomainRecord:\n    slots: [id]\nslots:\n  id: {identifier: true}\n  unconnected:\n    range: DomainRecord\n    multivalued: true\n    annotations:\n      asserts_absence:\n        value: null\n",
    );

    // A conformance violation in the catalog (string at an integer slot)
    // and a contradicted absence claim in the bench (gcp cites aws).
    fs::write(
        consumer.join("catalog-data.yaml"),
        "id: est1\nproviders:\n  - {id: aws, weight: heavy}\n  - {id: gcp, sponsor: aws}\n",
    )
    .unwrap();
    fs::write(
        consumer.join("bench-data.yaml"),
        "id: b1\nunconnected:\n  - cat:aws\n",
    )
    .unwrap();
    // The bench entry has no [generate] block at all: check policy alone
    // must be reachable without declaring any output.
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
catalog = { path = "./catalog-pkg" }
bench = { path = "./bench-pkg" }

[generate.catalog]
instances = ["catalog-data.yaml"]

[check.bench]
instances = ["bench-data.yaml"]
resolve_against = ["catalog"]
"#,
    )
    .unwrap();

    let run = |extra: &[&str]| {
        let mut args = vec!["verify"];
        args.extend_from_slice(extra);
        Command::new(env!("CARGO_BIN_EXE_panschema"))
            .args(&args)
            .current_dir(consumer)
            .output()
            .expect("run panschema")
    };

    let warned = run(&[]);
    let stderr = String::from_utf8_lossy(&warned.stderr);
    assert!(
        warned.status.success(),
        "warnings do not fail an unpromoted run: {stderr}"
    );
    assert!(
        stderr.contains("weight") && stderr.contains("expects an integer"),
        "the catalog's conformance violation is reported; got:\n{stderr}"
    );
    assert!(
        stderr.contains("stated absence does not hold"),
        "the bench's contradicted claim is reported; got:\n{stderr}"
    );
    assert!(
        !consumer.join("catalog.ttl").exists() && !consumer.join("bench.ttl").exists(),
        "verify writes nothing"
    );

    let strict = run(&["--strict"]);
    assert_eq!(
        strict.status.code(),
        FOUND,
        "--strict promotes the same findings: {}",
        String::from_utf8_lossy(&strict.stderr)
    );
}

#[test]
fn bare_verify_checks_an_absence_narrowed_by_the_joining_records_values() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    write_pkg(
        &consumer.join("catalog-pkg"),
        "catalog",
        "1.0.0",
        "catalog.yaml",
        "id: https://example.org/catalog\nname: catalog\ndefault_prefix: cat\nprefixes:\n  cat: https://example.org/catalog/\ndefault_range: string\nenums:\n  Verdict:\n    permissible_values: {good: {}, average: {}}\nslots:\n  id: {identifier: true}\nclasses:\n  Estate:\n    tree_root: true\n    slots: [id]\n    attributes:\n      wines: {range: Wine, multivalued: true, inlined_as_list: true}\n      assessments: {range: Assessment, multivalued: true, inlined_as_list: true}\n  Wine:\n    slots: [id]\n  Assessment:\n    slots: [id]\n    attributes:\n      wine: {range: Wine}\n      verdict: {range: Verdict}\n",
    );
    write_pkg(
        &consumer.join("bench-pkg"),
        "bench",
        "1.0.0",
        "bench.yaml",
        "id: https://example.org/bench\nname: bench\ndefault_prefix: bench\nprefixes:\n  bench: https://example.org/bench/\n  cat: https://example.org/catalog/\ndefault_range: string\nslots:\n  id: {identifier: true}\nclasses:\n  Bench:\n    tree_root: true\n    slots: [id]\n    attributes:\n      questions: {range: Question, multivalued: true, inlined_as_list: true}\n  Question:\n    slots: [id]\n    attributes:\n      unconnected:\n        range: uri\n        multivalued: true\n        annotations:\n          asserts_absence:\n            value:\n              via_slot: via\n              narrowed_by: {values_slot: connecting_values, slot_slot: slot, value_slot: value}\n      via: {range: uri}\n      connecting_values: {range: ConnectingValue, multivalued: true, inlined_as_list: true}\n  ConnectingValue:\n    attributes:\n      slot: {}\n      value: {}\n",
    );
    fs::write(
        consumer.join("catalog-data.yaml"),
        "id: est1\nwines:\n  - {id: zin}\nassessments:\n  - {id: va1, wine: zin, verdict: good}\n",
    )
    .unwrap();
    // q1 holds only because of its narrowing (va1 says good, not average);
    // q2 narrows by a slot no Assessment carries.
    fs::write(
        consumer.join("bench-data.yaml"),
        "id: b1\nquestions:\n  - id: q1\n    unconnected: ['cat:zin']\n    via: Assessment\n    \
         connecting_values: [{slot: verdict, value: average}]\n  - id: q2\n    \
         unconnected: ['cat:zin']\n    via: Assessment\n    \
         connecting_values: [{slot: color, value: red}]\n",
    )
    .unwrap();
    fs::write(
        consumer.join("panschema.toml"),
        "[schemas]\ncatalog = { path = \"./catalog-pkg\" }\nbench = { path = \"./bench-pkg\" }\n\n\
         [generate.catalog]\ninstances = [\"catalog-data.yaml\"]\n\n\
         [check.bench]\ninstances = [\"bench-data.yaml\"]\nresolve_against = [\"catalog\"]\n",
    )
    .unwrap();

    let strict = run_in(
        consumer,
        &["verify", "--strict", "--message-format", "json"],
    );
    let lines = json_lines(&strict);
    let absence_counts: Vec<_> = lines
        .iter()
        .filter(|line| line["reason"] == "summary" && line["family"] == "absence-claim")
        .map(|line| [&line["checked"], &line["failed"], &line["uncheckable"]].map(|n| n.as_u64()))
        .collect();
    assert_eq!(
        (
            strict.status.code(),
            absence_counts,
            kinds_and_levels(&lines)
                .into_iter()
                .map(|(kind, _)| kind)
                .collect::<Vec<_>>()
        ),
        (
            FOUND,
            vec![[Some(2), Some(1), Some(0)]],
            vec!["absence-claim/slot-not-carried".to_string()]
        ),
        "q1 holds by its narrowing, q2 fails on the slot no Assessment carries, and --strict \
         fails on it; got:\n{lines:#?}"
    );
}

#[test]
fn bare_verify_checks_an_empty_slot_claim() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    write_pkg(
        &consumer.join("catalog-pkg"),
        "catalog",
        "1.0.0",
        "catalog.yaml",
        "id: https://example.org/catalog\nname: catalog\ndefault_prefix: cat\nprefixes:\n  cat: https://example.org/catalog/\ndefault_range: string\nslots:\n  id: {identifier: true}\nclasses:\n  Estate:\n    tree_root: true\n    slots: [id]\n    attributes:\n      wines: {range: Wine, multivalued: true, inlined_as_list: true}\n  Wine:\n    slots: [id]\n    attributes:\n      maker: {}\n",
    );
    write_pkg(
        &consumer.join("bench-pkg"),
        "bench",
        "1.0.0",
        "bench.yaml",
        "id: https://example.org/bench\nname: bench\ndefault_prefix: bench\nprefixes:\n  bench: https://example.org/bench/\n  cat: https://example.org/catalog/\ndefault_range: string\nslots:\n  id: {identifier: true}\nclasses:\n  Bench:\n    tree_root: true\n    slots: [id]\n    attributes:\n      questions: {range: Question, multivalued: true, inlined_as_list: true}\n  Question:\n    slots: [id]\n    attributes:\n      expected_anchors: {range: uri, multivalued: true}\n      empty_slots:\n        range: EmptySlot\n        multivalued: true\n        inlined_as_list: true\n        annotations:\n          asserts_empty:\n            value: {record_slot: record, slot_slot: slot, among: expected_anchors}\n  EmptySlot:\n    attributes:\n      record: {range: uri}\n      slot: {}\n",
    );
    fs::write(
        consumer.join("catalog-data.yaml"),
        "id: est1\nwines:\n  - {id: zin}\n  - {id: merlot, maker: sterling}\n",
    )
    .unwrap();
    fs::write(
        consumer.join("bench-data.yaml"),
        "id: b1\nquestions:\n  - id: q1\n    expected_anchors: ['cat:zin', 'cat:merlot']\n    \
         empty_slots:\n      - {record: 'cat:zin', slot: maker}\n      - {record: 'cat:merlot', \
         slot: maker}\n",
    )
    .unwrap();
    fs::write(
        consumer.join("panschema.toml"),
        "[schemas]\ncatalog = { path = \"./catalog-pkg\" }\nbench = { path = \"./bench-pkg\" }\n\n\
         [generate.catalog]\ninstances = [\"catalog-data.yaml\"]\n\n\
         [check.bench]\ninstances = [\"bench-data.yaml\"]\nresolve_against = [\"catalog\"]\n",
    )
    .unwrap();

    let strict = run_in(
        consumer,
        &["verify", "--strict", "--message-format", "json"],
    );
    let lines = json_lines(&strict);
    let empty_counts: Vec<_> = lines
        .iter()
        .filter(|line| line["reason"] == "summary" && line["family"] == "empty-claim")
        .map(|line| [&line["checked"], &line["failed"], &line["uncheckable"]].map(|n| n.as_u64()))
        .collect();
    assert_eq!(
        (
            strict.status.code(),
            empty_counts,
            kinds_and_levels(&lines)
                .into_iter()
                .map(|(kind, _)| kind)
                .collect::<Vec<_>>()
        ),
        (
            FOUND,
            vec![[Some(2), Some(1), Some(0)]],
            vec!["empty-claim/has-value".to_string()]
        ),
        "zin has no maker, merlot's is sterling, and --strict fails on it; got:\n{lines:#?}"
    );
}

/// `require_namespace_coverage` closes the typo'd-namespace hole: an
/// external reference landing in no covered namespace warns instead of
/// passing as an outside vocabulary, and `--strict` fails on it.
#[test]
fn namespace_coverage_flags_references_outside_every_sibling() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    write_pkg(
        &consumer.join("catalog-pkg"),
        "catalog",
        "1.0.0",
        "catalog.yaml",
        "id: https://example.org/catalog\nname: catalog\ndefault_prefix: cat\nprefixes:\n  cat: https://example.org/catalog/\nclasses:\n  Estate:\n    tree_root: true\n    slots: [id, providers]\n  Provider:\n    slots: [id]\nslots:\n  id: {identifier: true}\n  providers: {range: Provider, multivalued: true, inlined_as_list: true}\n",
    );
    write_pkg(
        &consumer.join("bench-pkg"),
        "bench",
        "1.0.0",
        "bench.yaml",
        UNION_BENCH_SCHEMA,
    );
    fs::write(
        consumer.join("catalog-data.yaml"),
        "id: est1\nproviders:\n  - {id: aws}\n",
    )
    .unwrap();
    // One anchor resolves into the covered namespace; the other lands in a
    // typo'd lookalike that no sibling owns.
    fs::write(
        consumer.join("bench-data.yaml"),
        "id: b1\nanchors:\n  - cat:aws\n  - https://example.org/catalog-typo/gcp\n",
    )
    .unwrap();
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
catalog = { path = "./catalog-pkg" }
bench = { path = "./bench-pkg" }

[generate.catalog]
instances = ["catalog-data.yaml"]

[check.bench]
instances = ["bench-data.yaml"]
resolve_against = ["catalog"]
require_namespace_coverage = true
"#,
    )
    .unwrap();

    let run = |extra: &[&str]| {
        let mut args = vec!["verify"];
        args.extend_from_slice(extra);
        Command::new(env!("CARGO_BIN_EXE_panschema"))
            .args(&args)
            .current_dir(consumer)
            .output()
            .expect("run panschema")
    };
    let warned = run(&[]);
    let stderr = String::from_utf8_lossy(&warned.stderr);
    assert!(
        warned.status.success(),
        "warnings only without --strict: {stderr}"
    );
    assert!(
        stderr.contains("catalog-typo") && stderr.contains("no namespace covered"),
        "the uncovered reference is named; got:\n{stderr}"
    );
    let strict = run(&["--strict"]);
    assert_eq!(
        strict.status.code(),
        FOUND,
        "--strict fails on the uncovered reference"
    );
    assert!(
        String::from_utf8_lossy(&strict.stderr).contains("land in no covered namespace"),
        "got:\n{}",
        String::from_utf8_lossy(&strict.stderr)
    );
    let lines = json_lines(&run(&["--strict", "--message-format", "json"]));
    let reference: Vec<_> = lines
        .iter()
        .filter(|line| line["reason"] == "summary" && line["family"] == "reference")
        .map(|line| {
            (
                line["entry"].as_str().unwrap_or_default(),
                [&line["checked"], &line["failed"], &line["uncheckable"]]
                    .map(|n| n.as_u64().unwrap()),
            )
        })
        .collect();
    assert_eq!(
        (kinds_and_levels(&lines), reference),
        (
            vec![("reference/uncovered".to_string(), "error".to_string())],
            vec![("bench", [1, 0, 1])]
        ),
        "the reference summary counts the uncovered reference as one nothing could check, \
         so its counts fail when the run does; got:\n{lines:#?}"
    );
}

/// The cross-graph keys live under `[check.<name>]`; the old
/// `[generate.<name>]` placement is a parse error, not a silent no-op.
#[test]
fn resolve_keys_under_generate_are_a_parse_error() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    let pkg = consumer.join("pkg");
    write_pkg(
        &pkg,
        "g",
        "1.0.0",
        "g.yaml",
        "id: https://example.org/g\nname: g\nclasses:\n  Root:\n    tree_root: true\n    slots: [id]\nslots:\n  id: {identifier: true}\n",
    );
    fs::write(
        consumer.join("panschema.toml"),
        "[schemas]\ng = { path = \"./pkg\" }\n\n[generate.g]\nttl = \"g.ttl\"\nresolve_against = [\"other\"]\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("generate")
        .current_dir(consumer)
        .output()
        .expect("run panschema");
    assert_eq!(out.status.code(), COULD_NOT_RUN);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("unknown field") && stderr.contains("resolve_against"),
        "the misplacement is a parse error naming the key; got:\n{stderr}"
    );
}

#[test]
fn manifest_declines_checks_against_a_collided_sibling() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();

    let catalog_pkg = consumer.join("catalog-pkg");
    write_pkg(
        &catalog_pkg,
        "catalog",
        "1.0.0",
        "catalog.yaml",
        "id: https://example.org/catalog\nname: catalog\ndefault_prefix: cat\nprefixes:\n  cat: https://example.org/catalog/\nclasses:\n  Estate:\n    tree_root: true\n    slots: [id, providers]\n  Provider:\n    slots: [id]\nslots:\n  id: {identifier: true}\n  providers: {range: Provider, multivalued: true, inlined_as_list: true}\n",
    );

    let bench_pkg = consumer.join("bench-pkg");
    write_pkg(
        &bench_pkg,
        "bench",
        "1.0.0",
        "bench.yaml",
        "id: https://example.org/bench\nname: bench\ndefault_prefix: bench\nprefixes:\n  bench: https://example.org/bench/\n  cat: https://example.org/catalog/\nclasses:\n  Bench:\n    tree_root: true\n    slots: [id, unconnected]\n  DomainRecord:\n    slots: [id]\nslots:\n  id: {identifier: true}\n  unconnected:\n    range: DomainRecord\n    multivalued: true\n    annotations:\n      asserts_absence:\n        value: null\n",
    );

    // The catalog container reuses a contained record's id, so the sibling
    // loads without a container and its citations are unreliable.
    fs::write(
        consumer.join("catalog-data.yaml"),
        "id: aws\nproviders:\n  - {id: aws}\n  - {id: gcp}\n",
    )
    .unwrap();
    fs::write(
        consumer.join("bench-data.yaml"),
        "id: b1\nunconnected:\n  - cat:gcp\n",
    )
    .unwrap();
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
catalog = { path = "./catalog-pkg" }
bench = { path = "./bench-pkg" }

[generate.catalog]
ttl = "catalog.ttl"
instances = ["catalog-data.yaml"]

[generate.bench]
ttl = "bench.ttl"
instances = ["bench-data.yaml"]

[check.bench]
resolve_against = ["catalog"]
"#,
    )
    .unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("generate")
        .current_dir(consumer)
        .output()
        .expect("run panschema");
    assert_eq!(
        out.status.code(),
        COULD_NOT_RUN,
        "a collided sibling cannot be resolved against"
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("collides with a record's id"),
        "the refusal names the collision; got:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Schema-declared slot semantics end to end: each annotation on its
/// slot drives its check — holds, contradicted, `--strict`-refused, for
/// absence claims, version pins, and value claims alike — and a manifest
/// still carrying the retired `verify_absences` key is refused.
#[test]
fn schema_declared_slot_semantics_are_checked() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();

    let catalog_pkg = consumer.join("catalog-pkg");
    write_pkg(
        &catalog_pkg,
        "catalog",
        "1.0.0",
        "catalog.yaml",
        "id: https://example.org/catalog\nname: catalog\ndefault_prefix: cat\nprefixes:\n  cat: https://example.org/catalog/\nclasses:\n  Estate:\n    tree_root: true\n    slots: [id, providers, pairings]\n  Provider:\n    slots: [id, tier]\n  Pairing:\n    slots: [id, a, b]\nenums:\n  Tier:\n    permissible_values:\n      gold: {}\n      silver: {}\nslots:\n  id: {identifier: true}\n  tier: {range: Tier}\n  providers: {range: Provider, multivalued: true, inlined_as_list: true}\n  pairings: {range: Pairing, multivalued: true, inlined_as_list: true}\n  a: {range: Provider}\n  b: {range: Provider}\n",
    );

    let bench_pkg = consumer.join("bench-pkg");
    write_pkg(
        &bench_pkg,
        "bench",
        "1.0.0",
        "bench.yaml",
        "id: https://example.org/bench\nname: bench\ndefault_prefix: bench\nprefixes:\n  bench: https://example.org/bench/\n  cat: https://example.org/catalog/\nclasses:\n  Bench:\n    tree_root: true\n    slots: [id, target, target_version, questions]\n  Question:\n    slots: [id, unconnected, unreferenced, expected_values]\n  ExpectedValue:\n    slots: [record, slot, value]\n  DomainRecord:\n    slots: [id]\nslots:\n  id: {identifier: true}\n  record: {range: DomainRecord}\n  slot: {range: string}\n  value: {range: string}\n  expected_values:\n    range: ExpectedValue\n    multivalued: true\n    inlined_as_list: true\n    annotations:\n      asserts_value:\n        value:\n          record_slot: record\n          slot_slot: slot\n          value_slot: value\n          among: unconnected\n  target: {range: string}\n  target_version:\n    range: string\n    annotations:\n      records_version_of:\n        value:\n          sibling_slot: target\n  questions: {range: Question, multivalued: true, inlined_as_list: true}\n  unconnected:\n    range: DomainRecord\n    multivalued: true\n    annotations:\n      asserts_absence:\n        value: null\n  unreferenced:\n    range: uri\n    multivalued: true\n    annotations:\n      asserts_absence:\n        value: null\n",
    );

    fs::write(
        consumer.join("catalog-data.yaml"),
        "id: est1\nproviders:\n  - {id: aws, tier: gold}\n  - {id: gcp}\n  - {id: silent}\n",
    )
    .unwrap();
    let bench_data = |claimed_tier: &str| {
        format!(
            "id: b1\ntarget: catalog\ntarget_version: 1.0.0\nquestions:\n  - {{id: q1, \
             unconnected: [cat:aws, cat:gcp], unreferenced: [cat:silent], expected_values: \
             [{{record: cat:aws, slot: tier, value: {claimed_tier}}}]}}\n"
        )
    };
    fs::write(consumer.join("bench-data.yaml"), bench_data("gold")).unwrap();
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
catalog = { path = "./catalog-pkg" }
bench = { path = "./bench-pkg" }

[generate.catalog]
ttl = "catalog.ttl"
instances = ["catalog-data.yaml"]

[generate.bench]
ttl = "bench.ttl"
instances = ["bench-data.yaml"]

[check.bench]
resolve_against = ["catalog"]
"#,
    )
    .unwrap();

    let run = |extra: &[&str]| {
        let mut args = vec!["generate"];
        args.extend_from_slice(extra);
        Command::new(env!("CARGO_BIN_EXE_panschema"))
            .args(&args)
            .current_dir(consumer)
            .output()
            .expect("run panschema")
    };

    let holds = run(&["--strict"]);
    assert!(
        holds.status.success(),
        "no pairing joins the anchors, so the claim holds: {}",
        String::from_utf8_lossy(&holds.stderr)
    );
    assert!(
        String::from_utf8_lossy(&holds.stderr)
            .contains("2 of 2 stated absence claim(s) hold against `catalog`"),
        "every annotated slot's claim is counted; got:\n{}",
        String::from_utf8_lossy(&holds.stderr)
    );
    assert!(
        String::from_utf8_lossy(&holds.stderr)
            .contains("1 of 1 version pin(s) agree with `catalog`"),
        "the container's version pin is checked and counted; got:\n{}",
        String::from_utf8_lossy(&holds.stderr)
    );
    assert!(
        String::from_utf8_lossy(&holds.stderr)
            .contains("1 of 1 value claim(s) hold against `catalog`"),
        "the question's value claim is checked and counted; got:\n{}",
        String::from_utf8_lossy(&holds.stderr)
    );

    let per_file = |data: &str| {
        Command::new(env!("CARGO_BIN_EXE_panschema"))
            .args(["verify", "--schema", "bench-pkg/bench.yaml", "--data", data])
            .current_dir(consumer)
            .output()
            .expect("run panschema")
    };
    let unread = per_file("bench-data.yaml");
    let stderr = String::from_utf8_lossy(&unread.stderr);
    for (count, annotation) in [
        (2, "asserts_absence"),
        (1, "records_version_of"),
        (1, "asserts_value"),
    ] {
        assert!(
            stderr.contains(&format!(
                "note: bench-data.yaml: {count} `{annotation}` claim(s) not checked"
            )),
            "per-file verify counts the {annotation} claims it leaves unchecked as bare verify \
             counts them; got:\n{stderr}"
        );
    }
    assert_eq!(
        stderr
            .matches("`panschema verify --entry <name> --data bench-data.yaml --strict`")
            .count(),
        1,
        "one hint names the form that checks the file's claims; got:\n{stderr}"
    );
    assert_eq!(
        (
            unread.status.code(),
            String::from_utf8_lossy(&unread.stdout).contains("bench-data.yaml conforms")
        ),
        (Some(0), true),
        "unchecked claims are a note, not a finding; got:\n{stderr}"
    );
    fs::write(consumer.join("bench-empty.yaml"), "id: b2\n").unwrap();
    let stated_nothing = per_file("bench-empty.yaml");
    let stderr = String::from_utf8_lossy(&stated_nothing.stderr);
    assert_eq!(
        stated_nothing.status.code(),
        Some(0),
        "data stating no claim conforms; got:\n{stderr}"
    );
    assert!(
        !stderr.contains("note: bench-empty.yaml:") && !stderr.contains("--entry"),
        "data stating no claim gets no note and no hint; got:\n{stderr}"
    );
    let as_json = run_in(
        consumer,
        &[
            "verify",
            "--schema",
            "bench-pkg/bench.yaml",
            "--data",
            "bench-data.yaml",
            "--message-format",
            "json",
        ],
    );
    let lines = json_lines(&as_json);
    assert_eq!(
        kinds_and_levels(&lines),
        [
            ("absence-claim/unchecked".to_string(), "note".to_string()),
            ("version-pin/unchecked".to_string(), "note".to_string()),
            ("value-claim/unchecked".to_string(), "note".to_string()),
        ],
        "per-file JSON reports each family's unchecked claims as notes; got:\n{lines:#?}"
    );
    assert!(
        lines
            .iter()
            .filter(|line| line["reason"] == "finding")
            .all(|line| line["file"] == "bench-data.yaml" && line["entry"].is_null()),
        "each names the file and, outside a manifest, no entry; got:\n{lines:#?}"
    );
    assert_eq!(
        dataset_reads(&lines),
        [serde_json::json!({
            "reason": "dataset-read", "entry": null, "file": "bench-data.yaml",
            "root": "Bench", "records": 3
        })],
        "the root the file was read against and its record count, which the `conforms` \
         line carries for a person; got:\n{lines:#?}"
    );
    assert_eq!(
        (as_json.status.code(), lines.last()),
        (
            Some(0),
            Some(&serde_json::json!({"reason": "verify-finished", "success": true, "findings": 3}))
        ),
        "the run closes as a success, and stdout carries no `conforms` line; got:\n{lines:#?}"
    );
    assert_eq!(
        stderr_of(&as_json),
        stderr_of(&unread),
        "the human lines on stderr are the same in either format"
    );

    // `among` names the containing record's own values, which the file
    // holds, so a claimed record outside them fails without a sibling.
    let outside = bench_data("gold").replace("record: cat:aws", "record: cat:silent");
    fs::write(consumer.join("bench-outside.yaml"), &outside).unwrap();
    let outside_json = run_in(
        consumer,
        &[
            "verify",
            "--schema",
            "bench-pkg/bench.yaml",
            "--data",
            "bench-outside.yaml",
            "--message-format",
            "json",
        ],
    );
    let lines = json_lines(&outside_json);
    assert_eq!(
        (
            outside_json.status.code(),
            kinds_and_levels(&lines),
            lines.last()
        ),
        (
            FOUND,
            vec![
                ("value-claim/not-among".to_string(), "error".to_string()),
                ("absence-claim/unchecked".to_string(), "note".to_string()),
                ("version-pin/unchecked".to_string(), "note".to_string()),
            ],
            Some(
                &serde_json::json!({"reason": "verify-finished", "success": false, "findings": 3})
            )
        ),
        "the claim outside `among` fails per-file, and is not also counted unchecked; \
         got:\n{lines:#?}"
    );

    // `--entry` checks named files as one entry's data against the
    // manifest's siblings. The entry's generated and check-only data and
    // the catalog all carry a finding here, so a pass means none was read
    // as checked data.
    {
        let fixtures = consumer.join("fixtures");
        fs::create_dir(&fixtures).unwrap();
        let renamed = |data: String, n: char| {
            data.replace("id: b1", &format!("id: b{n}"))
                .replace("id: q1", &format!("id: q{n}"))
        };
        fs::write(fixtures.join("holds.yaml"), bench_data("gold")).unwrap();
        fs::write(
            fixtures.join("holds-too.yaml"),
            renamed(bench_data("gold"), '2'),
        )
        .unwrap();
        fs::write(fixtures.join("wrong.yaml"), bench_data("silver")).unwrap();
        fs::write(consumer.join("bench-data.yaml"), bench_data("silver")).unwrap();
        fs::write(
            consumer.join("bench-extra.yaml"),
            renamed(bench_data("silver"), '7'),
        )
        .unwrap();
        let manifest = fs::read_to_string(consumer.join("panschema.toml")).unwrap();
        assert!(manifest.ends_with("[check.bench]\nresolve_against = [\"catalog\"]\n"));
        fs::write(
            consumer.join("panschema.toml"),
            format!("{manifest}instances = [\"bench-extra.yaml\"]\n"),
        )
        .unwrap();
        let catalog_data = fs::read_to_string(consumer.join("catalog-data.yaml")).unwrap();
        fs::write(
            consumer.join("catalog-data.yaml"),
            format!("{catalog_data}  - {{id: odd, tier: bronze}}\n"),
        )
        .unwrap();
        let verify = |dir: &Path, args: &[&str]| run_in(dir, &[&["verify"][..], args].concat());

        let bare = verify(consumer, &["--strict"]);
        let stderr = String::from_utf8_lossy(&bare.stderr);
        assert_eq!(
            (
                bare.status.code(),
                stderr.contains("bench-data.yaml: value claim"),
                stderr.contains("bench-extra.yaml: value claim"),
                stderr.contains("catalog-data.yaml") && stderr.contains("bronze"),
            ),
            (FOUND, true, true, true),
            "bare verify reads the entry's generated and check-only data and the catalog, each \
             of which fails; got:\n{stderr}"
        );

        // Run from below the manifest's directory, so the named files only
        // resolve if they are read relative to the working directory.
        let holds = verify(
            &fixtures,
            &[
                "--entry",
                "bench",
                "--data",
                "holds.yaml",
                "--data",
                "./holds.yaml",
                "--data",
                "holds-too.yaml",
                "--strict",
            ],
        );
        let stderr = String::from_utf8_lossy(&holds.stderr);
        assert_eq!(
            holds.status.code(),
            Some(0),
            "the named files, read from the working directory, replace the entry's data and no \
             other entry is checked; got:\n{stderr}"
        );
        for summary in [
            "4 of 4 stated absence claim(s) hold against `catalog`",
            "2 of 2 version pin(s) agree with `catalog`",
            "2 of 2 value claim(s) hold against `catalog`",
        ] {
            assert!(
                stderr.contains(summary),
                "both named files' claims are checked against the declared sibling, a file \
                 named twice once, so stderr says `{summary}`; got:\n{stderr}"
            );
        }

        let wrong = verify(
            consumer,
            &["--entry", "bench", "--data", "fixtures/wrong.yaml"],
        );
        let stderr = String::from_utf8_lossy(&wrong.stderr);
        assert_eq!(
            (
                wrong.status.code(),
                stderr.contains("fixtures/wrong.yaml: value claim `q1.expected_values[0]`")
            ),
            (Some(0), true),
            "without --strict a failing claim in a named file warns, naming the file; \
             got:\n{stderr}"
        );
        let strict = verify(
            consumer,
            &[
                "--entry",
                "bench",
                "--data",
                "fixtures/wrong.yaml",
                "--strict",
            ],
        );
        let stderr = String::from_utf8_lossy(&strict.stderr);
        assert_eq!(
            (
                strict.status.code(),
                stderr.contains("1 value claim(s) do not hold")
            ),
            (FOUND, true),
            "a failing claim in a named file fails --strict; got:\n{stderr}"
        );
        for (strict, code, level) in [(false, Some(0), "warning"), (true, FOUND, "error")] {
            let mut args = vec![
                "--entry",
                "bench",
                "--data",
                "fixtures/wrong.yaml",
                "--message-format",
                "json",
            ];
            if strict {
                args.push("--strict");
            }
            let out = verify(consumer, &args);
            let lines = json_lines(&out);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let differs: Vec<_> = lines
                .iter()
                .filter(|line| line["kind"] == "value-claim/differs")
                .collect();
            let [finding] = differs[..] else {
                panic!("one value claim differs (strict {strict}); got:\n{lines:#?}");
            };
            assert_eq!(
                (
                    &finding["level"],
                    &finding["file"],
                    &finding["place"],
                    &finding["entry"]
                ),
                (
                    &serde_json::json!(level),
                    &serde_json::json!("fixtures/wrong.yaml"),
                    &serde_json::json!("q1.expected_values[0]"),
                    &serde_json::json!("bench")
                ),
                "the finding's level is what it does to this run (strict {strict}); \
                 got:\n{finding}"
            );
            assert!(
                lines
                    .iter()
                    .filter(|line| line["reason"] == "finding")
                    .all(|line| line["level"] == level),
                "every finding here counts as the value claim does (strict {strict}); \
                 got:\n{lines:#?}"
            );
            assert_eq!(
                dataset_reads(&lines),
                [serde_json::json!({
                    "reason": "dataset-read", "entry": "bench", "file": "fixtures/wrong.yaml",
                    "root": "Bench", "records": 3
                })],
                "the named file is the one read as the entry's data; got:\n{lines:#?}"
            );
            let message = finding["message"].as_str().unwrap();
            assert!(
                stderr.contains(&format!("warning: fixtures/wrong.yaml: {message}\n")),
                "the message is the one the human line prints; got:\n{stderr}"
            );
            if !strict {
                assert_eq!(
                    stderr,
                    stderr_of(&wrong),
                    "the human lines on stderr are the same in either format"
                );
            }
            let summaries: Vec<_> = lines
                .iter()
                .filter(|line| line["reason"] == "summary")
                .map(|line| {
                    assert_eq!(line["entry"], "bench", "a summary names its entry: {line}");
                    (
                        line["family"].as_str().unwrap().to_string(),
                        [&line["checked"], &line["failed"], &line["uncheckable"]]
                            .map(|n| n.as_u64().unwrap()),
                    )
                })
                .collect();
            assert_eq!(
                summaries,
                [
                    ("reference".to_string(), [3, 0, 0]),
                    ("absence-claim".to_string(), [2, 0, 0]),
                    ("version-pin".to_string(), [1, 0, 0]),
                    ("value-claim".to_string(), [1, 1, 0]),
                ],
                "each family that ran writes its counts; got:\n{lines:#?}"
            );
            let findings = lines
                .iter()
                .filter(|line| line["reason"] == "finding")
                .count();
            assert_eq!(
                (out.status.code(), lines.last()),
                (
                    code,
                    Some(&serde_json::json!({
                        "reason": "verify-finished", "success": !strict, "findings": findings
                    }))
                ),
                "the closing object counts the findings and agrees with the exit code \
                 (strict {strict}); got:\n{lines:#?}"
            );
        }

        fs::write(fixtures.join("malformed.yaml"), "id: b3\nbogus: 1\n").unwrap();
        let lenient = verify(
            consumer,
            &["--entry", "bench", "--data", "fixtures/malformed.yaml"],
        );
        let strict = verify(
            consumer,
            &[
                "--entry",
                "bench",
                "--data",
                "fixtures/malformed.yaml",
                "--strict",
            ],
        );
        assert_eq!(
            (
                lenient.status.code(),
                String::from_utf8_lossy(&lenient.stderr)
                    .contains("warning: fixtures/malformed.yaml:"),
                strict.status.code()
            ),
            (Some(0), true, FOUND),
            "a named file that does not conform warns, and fails --strict, as in bare verify; \
             got:\n{}",
            String::from_utf8_lossy(&lenient.stderr)
        );
        let violation = run_in(
            consumer,
            &[
                "verify",
                "--schema",
                "bench-pkg/bench.yaml",
                "--data",
                "fixtures/malformed.yaml",
                "--message-format",
                "json",
            ],
        );
        let lines = json_lines(&violation);
        assert_eq!(
            (
                violation.status.code(),
                kinds_and_levels(&lines),
                lines.last().map(|line| line["success"].clone())
            ),
            (
                FOUND,
                vec![(
                    "conformance/undeclared-field".to_string(),
                    "error".to_string()
                )],
                Some(serde_json::json!(false))
            ),
            "a violation fails the per-file form, so it is an error and the run closes as a \
             failure; got:\n{lines:#?}"
        );

        // The schema's own diagnostics print but are bare verify's to
        // refuse: a named file's result is its own findings.
        let bench_schema_path = bench_pkg.join("bench.yaml");
        let bench_schema = fs::read_to_string(&bench_schema_path).unwrap();
        fs::write(
            &bench_schema_path,
            format!("{bench_schema}  stray: {{range: Nowhere}}\n"),
        )
        .unwrap();
        let schema_defect = verify(
            consumer,
            &[
                "--entry",
                "bench",
                "--data",
                "fixtures/holds.yaml",
                "--strict",
            ],
        );
        let stderr = String::from_utf8_lossy(&schema_defect.stderr);
        assert_eq!(
            (schema_defect.status.code(), stderr.contains("`Nowhere`")),
            (Some(0), true),
            "a schema diagnostic warns without failing a named file that holds; got:\n{stderr}"
        );
        // A dangling range is a defect bare `verify --strict` refuses, so
        // only there does it fail the run; checking data, it warns.
        let entry_form = [
            "verify",
            "--entry",
            "bench",
            "--data",
            "fixtures/holds.yaml",
        ];
        let per_file = [
            "verify",
            "--schema",
            "bench-pkg/bench.yaml",
            "--data",
            "fixtures/holds.yaml",
        ];
        let bench = serde_json::json!("bench");
        for (args, entry, level, code) in [
            (&entry_form[..], &bench, "warning", Some(0)),
            (
                &[&entry_form[..], &["--strict"]].concat(),
                &bench,
                "warning",
                Some(0),
            ),
            (&per_file[..], &serde_json::Value::Null, "warning", Some(0)),
            (&["verify"][..], &bench, "warning", Some(0)),
            (&["verify", "--strict"][..], &bench, "error", FOUND),
        ] {
            let out = run_in(consumer, &[args, &["--message-format", "json"]].concat());
            let lines = json_lines(&out);
            assert_eq!(
                (
                    out.status.code(),
                    lines.last().map(|line| line["success"].clone())
                ),
                (code, Some(serde_json::json!(code == Some(0)))),
                "{args:?}: an `error` is what fails the run; got:\n{lines:#?}"
            );
            let warning = lines
                .iter()
                .find(|line| line["kind"] == "schema/dangling-reference" && line["entry"] == *entry)
                .unwrap_or_else(|| {
                    panic!("{args:?}: the dangling range is a finding of its own kind; got:\n{lines:#?}")
                });
            assert!(
                warning["level"] == level
                    && warning["place"].is_null()
                    && warning["file"]
                        .as_str()
                        .is_some_and(|f| f.ends_with("bench.yaml"))
                    && warning["message"]
                        .as_str()
                        .is_some_and(|m| m.contains("Nowhere")),
                "{args:?}: it is a `{level}` naming the schema file and its entry; got:\n{warning}"
            );
        }
        fs::write(&bench_schema_path, bench_schema).unwrap();

        // A sibling's defect fails the run under its own entry; repeated
        // under the entry that resolves against it, it warns.
        let catalog_schema_path = catalog_pkg.join("catalog.yaml");
        let catalog_schema = fs::read_to_string(&catalog_schema_path).unwrap();
        fs::write(
            &catalog_schema_path,
            format!("{catalog_schema}  stray: {{range: Nowhere}}\n"),
        )
        .unwrap();
        let lines = json_lines(&run_in(
            consumer,
            &["verify", "--strict", "--message-format", "json"],
        ));
        let mut levels: Vec<(String, String)> = lines
            .iter()
            .filter(|line| line["kind"] == "schema/dangling-reference")
            .map(|line| {
                (
                    line["entry"].as_str().unwrap_or_default().to_string(),
                    line["level"].as_str().unwrap_or_default().to_string(),
                )
            })
            .collect();
        levels.sort();
        assert_eq!(
            levels,
            [
                ("bench".to_string(), "warning".to_string()),
                ("catalog".to_string(), "error".to_string()),
            ],
            "the catalog's dangling range is an error under its own entry and a warning \
             where bench loads it as a sibling; got:\n{lines:#?}"
        );
        fs::write(&catalog_schema_path, catalog_schema).unwrap();

        // With no sibling to read, the claims a named file states are
        // findings, never a pass.
        fs::write(
            consumer.join("panschema.toml"),
            manifest
                .strip_suffix("[check.bench]\nresolve_against = [\"catalog\"]\n")
                .unwrap(),
        )
        .unwrap();
        let unread = verify(
            consumer,
            &["--entry", "bench", "--data", "fixtures/wrong.yaml"],
        );
        let stderr = String::from_utf8_lossy(&unread.stderr);
        assert_eq!(
            (
                unread.status.code(),
                stderr.contains(
                    "warning: fixtures/wrong.yaml: 1 `asserts_value` claim(s) not checked: \
                     [check.bench] names no resolve_against siblings"
                )
            ),
            (Some(0), true),
            "claims no sibling can check warn per family; got:\n{stderr}"
        );
        let strict = verify(
            consumer,
            &[
                "--entry",
                "bench",
                "--data",
                "fixtures/wrong.yaml",
                "--strict",
            ],
        );
        let stderr = String::from_utf8_lossy(&strict.stderr);
        assert_eq!(
            (
                strict.status.code(),
                stderr.contains("4 claim(s) not checked for want of sibling graphs")
            ),
            (FOUND, true),
            "unread claims fail --strict; got:\n{stderr}"
        );
        let lines = json_lines(&verify(
            consumer,
            &[
                "--entry",
                "bench",
                "--data",
                "fixtures/wrong.yaml",
                "--message-format",
                "json",
            ],
        ));
        let found = kinds_and_levels(&lines);
        for (kind, level) in [
            ("check/no-resolve-against", "note"),
            ("value-claim/unchecked", "warning"),
        ] {
            assert!(
                found.contains(&(kind.to_string(), level.to_string())),
                "with no siblings the policy note and the unread claims each carry a kind; \
                 `{kind}` at `{level}` missing from:\n{lines:#?}"
            );
        }
        let states_nothing = verify(
            consumer,
            &["--entry", "bench", "--data", "bench-empty.yaml", "--strict"],
        );
        assert_eq!(
            states_nothing.status.code(),
            Some(0),
            "a named file stating no claim has nothing unread; got:\n{}",
            String::from_utf8_lossy(&states_nothing.stderr)
        );
        let outside = fs::read_to_string(consumer.join("bench-outside.yaml")).unwrap();
        fs::write(fixtures.join("outside.yaml"), &outside).unwrap();
        let named_outside = verify(
            consumer,
            &[
                "--entry",
                "bench",
                "--data",
                "fixtures/outside.yaml",
                "--message-format",
                "json",
            ],
        );
        let found = kinds_and_levels(&json_lines(&named_outside));
        assert_eq!(
            (
                named_outside.status.code(),
                found
                    .iter()
                    .filter(|(kind, level)| kind == "value-claim/not-among" && level == "warning")
                    .count(),
                found
                    .iter()
                    .any(|(kind, _)| kind == "value-claim/unchecked"),
            ),
            (Some(0), 1, false),
            "with no sibling, a claim outside `among` warns once and is not unread; \
             got:\n{found:#?}"
        );
        let strict_outside = verify(
            consumer,
            &[
                "--entry",
                "bench",
                "--data",
                "fixtures/outside.yaml",
                "--strict",
            ],
        );
        let stderr = String::from_utf8_lossy(&strict_outside.stderr);
        assert_eq!(
            (
                strict_outside.status.code(),
                stderr.contains("1 stated claim(s) do not hold; 3 claim(s) not checked"),
                stderr.contains("conformance finding(s)"),
            ),
            (FOUND, true, false),
            "and --strict fails on it as a claim, not as a conformance finding; got:\n{stderr}"
        );
        fs::write(consumer.join("bench-data.yaml"), &outside).unwrap();
        let bare_outside = verify(consumer, &["--strict", "--message-format", "json"]);
        let bench_kinds: Vec<(String, String)> = json_lines(&bare_outside)
            .into_iter()
            .filter(|line| {
                line["reason"] == "finding"
                    && line["entry"] == "bench"
                    && line["file"]
                        .as_str()
                        .is_some_and(|file| file.ends_with("bench-data.yaml"))
            })
            .map(|line| {
                (
                    line["kind"].as_str().unwrap_or_default().to_string(),
                    line["level"].as_str().unwrap_or_default().to_string(),
                )
            })
            .collect();
        assert_eq!(
            (bare_outside.status.code(), bench_kinds),
            (
                FOUND,
                vec![("value-claim/not-among".to_string(), "error".to_string())]
            ),
            "bare verify with no sibling fails a declared dataset's claim outside `among`"
        );
        let generated = run(&["--strict"]);
        let stderr = String::from_utf8_lossy(&generated.stderr);
        assert_eq!(
            (
                generated.status.code(),
                stderr.contains("value claim `q1.expected_values[0]`"),
                stderr.contains("schema `bench`, check: 1 stated claim(s) do not hold"),
            ),
            (FOUND, true, true),
            "generate --strict refuses the claim verify --strict refuses; got:\n{stderr}"
        );
        fs::write(consumer.join("bench-data.yaml"), bench_data("silver")).unwrap();
        fs::write(
            consumer.join("panschema.toml"),
            format!("{manifest}instances = [\"bench-extra.yaml\"]\n"),
        )
        .unwrap();
        let with_siblings = kinds_and_levels(&json_lines(&verify(
            consumer,
            &[
                "--entry",
                "bench",
                "--data",
                "fixtures/outside.yaml",
                "--message-format",
                "json",
            ],
        )));
        assert_eq!(
            with_siblings
                .iter()
                .filter(|(kind, _)| kind == "value-claim/not-among")
                .count(),
            1,
            "with siblings the cross-graph check alone reports it; got:\n{with_siblings:#?}"
        );

        for (args, refused, named) in [
            (
                &["--entry", "nope", "--data", "fixtures/holds.yaml"][..],
                "an entry naming no [schemas] entry",
                "`nope`",
            ),
            (
                &["--entry", "bench"][..],
                "--entry without --data",
                "required arguments were not provided",
            ),
            (
                &[
                    "--entry",
                    "bench",
                    "--schema",
                    "bench-pkg/bench.yaml",
                    "--data",
                    "fixtures/holds.yaml",
                ][..],
                "--entry with --schema",
                "cannot be used with",
            ),
        ] {
            let out = verify(consumer, args);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(
                (out.status.code(), stderr.contains(named)),
                (COULD_NOT_RUN, true),
                "{refused} is refused, naming {named}; got:\n{stderr}"
            );
        }
        let cannot_run = verify(
            consumer,
            &[
                "--entry",
                "nope",
                "--data",
                "fixtures/holds.yaml",
                "--message-format",
                "json",
            ],
        );
        assert_eq!(
            (cannot_run.status.code(), json_lines(&cannot_run)),
            (COULD_NOT_RUN, vec![]),
            "a run that cannot finish writes no closing object"
        );
        let mut reader_gone = Command::new(env!("CARGO_BIN_EXE_panschema"))
            .args([
                "verify",
                "--entry",
                "bench",
                "--data",
                "fixtures/wrong.yaml",
                "--strict",
                "--message-format",
                "json",
            ])
            .current_dir(consumer)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("run panschema");
        drop(reader_gone.stdout.take());
        assert_eq!(
            reader_gone.wait().expect("panschema exits").code(),
            FOUND,
            "a reader that stops reading the JSON leaves the exit code the findings earn"
        );
        let unknown = verify(
            consumer,
            &[
                "--entry",
                "bench",
                "--data",
                "fixtures/holds.yaml",
                "--message-format",
                "xml",
            ],
        );
        assert_eq!(
            unknown.status.code(),
            COULD_NOT_RUN,
            "an unknown message format is refused; got:\n{}",
            stderr_of(&unknown)
        );

        fs::write(consumer.join("panschema.toml"), manifest).unwrap();
        fs::write(consumer.join("catalog-data.yaml"), catalog_data).unwrap();
        fs::write(consumer.join("bench-data.yaml"), bench_data("gold")).unwrap();
    }

    // A claimed value the sibling record does not carry warns naming the
    // entry and what the sibling holds, and fails under --strict.
    fs::write(consumer.join("bench-data.yaml"), bench_data("silver")).unwrap();
    let wrong_value = run(&[]);
    let stderr = String::from_utf8_lossy(&wrong_value.stderr);
    assert_eq!(
        wrong_value.status.code(),
        Some(0),
        "without --strict a failing value claim is a warning; got:\n{stderr}"
    );
    assert!(
        stderr.contains(
            "value claim `q1.expected_values[0]`: claims https://example.org/catalog/aws \
             carries `silver` at `tier`, but in `catalog` it carries `gold`"
        ),
        "a wrong value warns naming the entry, the claim, and the sibling's value; got:\n{stderr}"
    );
    let strict = run(&["--strict"]);
    assert_eq!(
        (
            strict.status.code(),
            String::from_utf8_lossy(&strict.stderr).contains("1 value claim(s) do not hold")
        ),
        (FOUND, true),
        "a failing value claim fails --strict; got:\n{}",
        String::from_utf8_lossy(&strict.stderr)
    );

    // With no absence claim declared, value claims still read the
    // sibling's records; a value the slot's range cannot read is
    // uncheckable, which --strict refuses.
    {
        let bench_schema_path = bench_pkg.join("bench.yaml");
        let bench_schema = fs::read_to_string(&bench_schema_path).unwrap();
        let absence = "    annotations:\n      asserts_absence:\n        value: null\n";
        assert_eq!(bench_schema.matches(absence).count(), 2);
        fs::write(&bench_schema_path, bench_schema.replace(absence, "")).unwrap();
        fs::write(consumer.join("bench-data.yaml"), bench_data("gold")).unwrap();
        let value_only = run(&["--strict"]);
        let stderr = String::from_utf8_lossy(&value_only.stderr);
        assert_eq!(
            (
                value_only.status.code(),
                stderr.contains("1 of 1 value claim(s) hold against `catalog`")
            ),
            (Some(0), true),
            "value claims are checked when they are the only claims declared; got:\n{stderr}"
        );
        fs::write(consumer.join("bench-data.yaml"), bench_data("bronze")).unwrap();
        let unreadable = run(&["--strict"]);
        let stderr = String::from_utf8_lossy(&unreadable.stderr);
        assert_eq!(
            (
                unreadable.status.code(),
                stderr.contains("`bronze` is not a permissible value of `Tier`"),
                stderr.contains("1 value claim(s) could not be checked")
            ),
            (FOUND, true, true),
            "an unreadable value is uncheckable and fails --strict; got:\n{stderr}"
        );
        fs::write(&bench_schema_path, bench_schema).unwrap();
    }
    fs::write(consumer.join("bench-data.yaml"), bench_data("gold")).unwrap();

    // The catalog moves on without the benchmark: its pin no longer
    // agrees, which warns, and fails under --strict.
    let publish_path = catalog_pkg.join("panschema-publish.toml");
    let pinned = fs::read_to_string(&publish_path).unwrap();
    assert!(pinned.contains("version = \"1.0.0\""));
    fs::write(
        &publish_path,
        pinned.replace("version = \"1.0.0\"", "version = \"1.1.0\""),
    )
    .unwrap();
    let moved = run(&[]);
    let stderr = String::from_utf8_lossy(&moved.stderr);
    assert!(
        moved.status.success()
            && stderr.contains("`b1`")
            && stderr.contains("target_version")
            && stderr.contains("1.0.0")
            && stderr.contains("1.1.0")
            && stderr.contains("`catalog`"),
        "a stale pin warns naming the record, slot, both versions, and the sibling; got:\n{stderr}"
    );
    let strict = run(&["--strict"]);
    assert_eq!(
        (
            strict.status.code(),
            String::from_utf8_lossy(&strict.stderr).contains("version pin(s) disagree")
        ),
        (FOUND, true),
        "a stale pin fails --strict; got:\n{}",
        String::from_utf8_lossy(&strict.stderr)
    );
    fs::write(&publish_path, pinned).unwrap();

    // A pairing joining the two anchors contradicts the claim.
    fs::write(
        consumer.join("catalog-data.yaml"),
        "id: est1\nproviders:\n  - {id: aws, tier: gold}\n  - {id: gcp}\n  - {id: silent}\npairings:\n  - {id: p1, a: aws, b: gcp}\n",
    )
    .unwrap();
    let contradicted = run(&[]);
    assert!(
        contradicted.status.success(),
        "without --strict a contradicted claim is a warning: {}",
        String::from_utf8_lossy(&contradicted.stderr)
    );
    assert!(
        String::from_utf8_lossy(&contradicted.stderr).contains("the stated absence does not hold"),
        "the warning names the contradiction; got:\n{}",
        String::from_utf8_lossy(&contradicted.stderr)
    );
    let strict = run(&["--strict"]);
    assert_eq!(
        strict.status.code(),
        FOUND,
        "--strict must refuse a contradicted absence claim"
    );
    assert!(
        String::from_utf8_lossy(&strict.stderr).contains("stated absence claim(s) do not hold"),
        "got:\n{}",
        String::from_utf8_lossy(&strict.stderr)
    );

    // The binding lives on the schema now; a manifest still carrying the
    // retired key is refused, naming it.
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
catalog = { path = "./catalog-pkg" }
bench = { path = "./bench-pkg" }

[generate.catalog]
ttl = "catalog.ttl"
instances = ["catalog-data.yaml"]

[generate.bench]
ttl = "bench.ttl"
instances = ["bench-data.yaml"]

[check.bench]
resolve_against = ["catalog"]
verify_absences = { slot = "unconnected" }
"#,
    )
    .unwrap();
    let retired_key = run(&[]);
    assert_eq!(
        retired_key.status.code(),
        COULD_NOT_RUN,
        "the retired manifest key is refused"
    );
    assert!(
        String::from_utf8_lossy(&retired_key.stderr).contains("verify_absences"),
        "the refusal names the retired key; got:\n{}",
        String::from_utf8_lossy(&retired_key.stderr)
    );

    // Declared claims nothing verifies are noted: without
    // resolve_against, the consumer would otherwise silently weaken the
    // contract to nothing.
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
catalog = { path = "./catalog-pkg" }
bench = { path = "./bench-pkg" }

[generate.catalog]
ttl = "catalog.ttl"
instances = ["catalog-data.yaml"]

[generate.bench]
ttl = "bench.ttl"
instances = ["bench-data.yaml"]
"#,
    )
    .unwrap();
    let unverified = run(&[]);
    assert!(
        unverified.status.success(),
        "declared-but-unverified claims are a note, not an error: {}",
        String::from_utf8_lossy(&unverified.stderr)
    );
    let stderr = String::from_utf8_lossy(&unverified.stderr);
    assert!(
        stderr.contains("declares 2 absence-claim slot(s)")
            && stderr.contains("declares 1 value-claim slot(s)"),
        "the note counts each family's unverified declarations; got:\n{stderr}"
    );

    // A defective pin declaration is a load warning the strict gate refuses.
    let bench_schema_path = bench_pkg.join("bench.yaml");
    let bench_schema = fs::read_to_string(&bench_schema_path).unwrap();
    assert!(bench_schema.contains("sibling_slot: target"));
    fs::write(
        &bench_schema_path,
        bench_schema.replace("sibling_slot: target", "sibling_slot: ghost"),
    )
    .unwrap();
    let defective = run(&["--strict"]);
    let stderr = String::from_utf8_lossy(&defective.stderr);
    assert_eq!(
        (
            defective.status.code(),
            stderr.contains("`records_version_of`") && stderr.contains("ghost")
        ),
        (FOUND, true),
        "a defective declaration fails --strict naming the slot it points at; got:\n{stderr}"
    );
    fs::write(&bench_schema_path, bench_schema).unwrap();
}

/// A benchmark authored with bare anchors expanding against its own
/// declared base verifies exactly like the same benchmark authored with
/// absolute IRIs: the claims hold rather than reporting unresolvable
/// anchors, which is only possible if expansion produced the sibling's
/// minted IRIs.
#[test]
fn bare_anchors_expand_and_verify_like_absolute_iris() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    write_pkg(
        &consumer.join("catalog-pkg"),
        "catalog",
        "1.0.0",
        "catalog.yaml",
        "id: https://example.org/catalog\nname: catalog\ndefault_prefix: cat\nprefixes:\n  cat: https://example.org/catalog/\nclasses:\n  Estate:\n    tree_root: true\n    slots: [id, providers]\n  Provider:\n    slots: [id]\nslots:\n  id: {identifier: true}\n  providers: {range: Provider, multivalued: true, inlined_as_list: true}\n",
    );
    write_pkg(
        &consumer.join("bench-pkg"),
        "bench",
        "1.0.0",
        "bench.yaml",
        "id: https://example.org/bench\nname: bench\ndefault_prefix: bench\nprefixes:\n  bench: https://example.org/bench/\nclasses:\n  Bench:\n    tree_root: true\n    slots: [id, target_schema, unconnected]\nslots:\n  id: {identifier: true}\n  target_schema: {range: uri}\n  unconnected:\n    range: uri\n    multivalued: true\n    annotations:\n      asserts_absence:\n        value: null\n      expand_against: target_schema\n",
    );
    fs::write(
        consumer.join("catalog-data.yaml"),
        "id: est1\nproviders:\n  - {id: aws}\n  - {id: gcp}\n",
    )
    .unwrap();
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
catalog = { path = "./catalog-pkg" }
bench = { path = "./bench-pkg" }

[generate.catalog]
instances = ["catalog-data.yaml"]

[check.bench]
instances = ["bench-data.yaml"]
resolve_against = ["catalog"]
"#,
    )
    .unwrap();

    let run = || {
        Command::new(env!("CARGO_BIN_EXE_panschema"))
            .arg("verify")
            .current_dir(consumer)
            .output()
            .expect("run panschema")
    };
    let note = "1 of 1 stated absence claim(s) hold against `catalog`";

    fs::write(
        consumer.join("bench-data.yaml"),
        "id: b1\ntarget_schema: https://example.org/catalog/\nunconnected:\n  - aws\n  - gcp\n",
    )
    .unwrap();
    let bare = run();
    assert!(
        String::from_utf8_lossy(&bare.stderr).contains(note),
        "bare anchors expand to the sibling's IRIs and the claim verifies; got:\n{}",
        String::from_utf8_lossy(&bare.stderr)
    );

    fs::write(
        consumer.join("bench-data.yaml"),
        "id: b1\ntarget_schema: https://example.org/catalog/\nunconnected:\n  - https://example.org/catalog/aws\n  - https://example.org/catalog/gcp\n",
    )
    .unwrap();
    let absolute = run();
    assert!(
        String::from_utf8_lossy(&absolute.stderr).contains(note),
        "the absolute spelling verifies identically; got:\n{}",
        String::from_utf8_lossy(&absolute.stderr)
    );
}

/// A defective `asserts_absence` declaration — here a `via_slot` no
/// class carries — warns at load and fails `--strict`, on the generate
/// path and the bare-verify path alike.
#[test]
fn a_defective_absence_declaration_fails_strict() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    let pkg = consumer.join("pkg");
    write_pkg(
        &pkg,
        "bench",
        "1.0.0",
        "bench.yaml",
        "id: https://example.org/bench\nname: bench\ndefault_prefix: bench\nprefixes:\n  bench: https://example.org/bench/\nclasses:\n  Bench:\n    tree_root: true\n    slots: [id, unconnected]\n  DomainRecord:\n    slots: [id]\nslots:\n  id: {identifier: true}\n  unconnected:\n    range: DomainRecord\n    multivalued: true\n    annotations:\n      asserts_absence:\n        value:\n          via_slot: ghost\n",
    );
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
bench = { path = "./pkg" }

[generate.bench]
ttl = "bench.ttl"
"#,
    )
    .unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_panschema"))
            .args(args)
            .current_dir(consumer)
            .output()
            .expect("run panschema")
    };
    let warned = run(&["generate"]);
    assert!(
        warned.status.success(),
        "without --strict the defect is a warning: {}",
        String::from_utf8_lossy(&warned.stderr)
    );
    assert!(
        String::from_utf8_lossy(&warned.stderr).contains("asserts_absence"),
        "the warning names the declaration; got:\n{}",
        String::from_utf8_lossy(&warned.stderr)
    );
    for args in [&["generate", "--strict"][..], &["verify", "--strict"][..]] {
        let strict = run(args);
        assert_eq!(
            strict.status.code(),
            FOUND,
            "`{}` refuses the defective declaration",
            args.join(" ")
        );
    }
}

/// A manifest naming instance data that isn't there fails loudly, naming the
/// schema and the path, rather than quietly publishing a T-box-only page.
#[test]
fn manifest_instances_path_that_does_not_exist_fails() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    write_sample_pkg(consumer, "sample-pkg");
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
sample_schema = { path = "./sample-pkg" }

[generate.sample_schema]
html = "docs/"
instances = ["data/absent.yaml"]
"#,
    )
    .expect("write manifest");

    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("generate")
        .current_dir(consumer)
        .output()
        .expect("run panschema");
    assert_eq!(
        out.status.code(),
        COULD_NOT_RUN,
        "a missing instances path must fail the build"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("sample_schema") && stderr.contains("absent.yaml"),
        "the error should name the schema and the missing file; got: {stderr}"
    );
}

/// `panschema generate` against a manifest that lists `[schemas]` but
/// has NO `[generate.<name>]` blocks prints a "No outputs generated"
/// hint and still exits cleanly. Catches the `!produced_anything`
/// guard from flipping to `produced_anything` (which would print the
/// hint only when outputs WERE generated — exact-opposite bug).
#[test]
fn manifest_driven_generate_prints_hint_when_no_generate_block() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();

    write_sample_pkg(consumer, "sample-pkg");
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
sample_schema = { path = "./sample-pkg" }
"#,
    )
    .expect("write manifest");

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("generate")
        .current_dir(consumer)
        .output()
        .expect("panschema");
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("No outputs generated"),
        "stderr should suggest adding a generate block; got:\n{stderr}"
    );
}

/// `panschema generate --format ttl` (or `rust`, or any format that
/// projects neither construct) for a schema with `rules` and `unique_keys`
/// warns that neither will appear in that output — both are IR-modeled (so
/// the unmodeled-construct guard stays silent), but the requested writer
/// doesn't project them, and that gap must not be silent either. The warning
/// names the format actually requested — an earlier version of this warning
/// hardcoded "RDF/OWL" even when the requested format was `rust`, which
/// has nothing to do with RDF. `--format html` gets no such warning,
/// since the HTML writer renders both.
#[test]
fn cli_generate_non_html_warns_unprojected_constructs() {
    let schema_yaml = r#"
id: https://example.org/unprojected-gap
name: unprojected_gap
default_range: string
classes:
  Deployment:
    attributes:
      status:
        range: string
    rules:
      - description: an actual deployment must name its environment
        preconditions:
          slot_conditions:
            status:
              equals_string: actual
  Offering:
    attributes:
      service_type:
        range: string
      offered_by:
        range: string
    unique_keys:
      k:
        unique_key_slots: [service_type, offered_by]
"#;
    let scratch = tempfile::tempdir().expect("tempdir");
    let tmp = scratch.path();
    let schema_path = tmp.join("schema.yaml");
    fs::write(&schema_path, schema_yaml).unwrap();

    for format in ["ttl", "rust"] {
        let out_path = tmp.join(format!("out_{format}"));
        let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
            .args([
                "generate",
                "--schema",
                schema_path.to_str().unwrap(),
                "--output",
                out_path.to_str().unwrap(),
                "--format",
                format,
            ])
            .output()
            .expect("panschema");
        assert!(output.status.success(), "format {format} should succeed");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("Deployment") && stderr.contains("rules"),
            "{format} should warn that Deployment's rules aren't emitted; got:\n{stderr}"
        );
        assert!(
            stderr.contains("Offering") && stderr.contains("unique_keys"),
            "{format} should warn that Offering's unique_keys aren't emitted; got:\n{stderr}"
        );
        assert!(
            stderr.contains(&format!("`{format}`")),
            "{format}'s warning must name the actually-requested format; got:\n{stderr}"
        );
        assert!(
            stderr.lines().any(|l| l.contains("declares `rules`")
                && l.contains("the `shacl` format carries them as shapes")),
            "{format}'s rules warning points at the projection that carries them; got:\n{stderr}"
        );
        assert!(
            stderr
                .lines()
                .any(|l| l.contains("declares `unique_keys`") && !l.contains("shacl")),
            "the shapes pointer belongs to `rules` alone; got:\n{stderr}"
        );
        assert!(
            !stderr.contains("RDF/OWL"),
            "{format}'s warning must not hardcode RDF/OWL; got:\n{stderr}"
        );
    }

    let html_output = tmp.join("html_out");
    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "generate",
            "--schema",
            schema_path.to_str().unwrap(),
            "--output",
            html_output.to_str().unwrap(),
            "--format",
            "html",
        ])
        .output()
        .expect("panschema");
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("does not emit"),
        "html format renders both rules and unique_keys, so it must not warn about the gap; got:\n{stderr}"
    );
}

/// `panschema generate --strict` exits non-zero on a dangling reference (here
/// a slot `range` naming no class/enum/type/primitive), not just warns. The
/// same schema without `--strict` succeeds with a warning naming the missing
/// reference.
#[test]
fn cli_generate_strict_fails_on_a_dangling_reference() {
    let schema_yaml = r#"
id: https://example.org/dangling
name: dangling
classes:
  Order:
    slots: [ships_to]
slots:
  ships_to:
    range: Warehouse
"#;
    let scratch = tempfile::tempdir().expect("tempdir");
    let tmp = scratch.path();
    let schema_path = tmp.join("schema.yaml");
    fs::write(&schema_path, schema_yaml).unwrap();

    let run = |extra: &[&str]| {
        let out_path = tmp.join("out");
        let mut args = vec![
            "generate",
            "--schema",
            schema_path.to_str().unwrap(),
            "--output",
            out_path.to_str().unwrap(),
            "--format",
            "ttl",
        ];
        args.extend_from_slice(extra);
        Command::new(env!("CARGO_BIN_EXE_panschema"))
            .args(&args)
            .output()
            .expect("panschema")
    };

    let strict = run(&["--strict"]);
    assert_eq!(
        strict.status.code(),
        FOUND,
        "--strict must fail on a dangling reference"
    );
    let strict_err = String::from_utf8_lossy(&strict.stderr);
    assert!(
        strict_err.contains("Warehouse"),
        "the failure must name the missing reference; got:\n{strict_err}"
    );

    let lax = run(&[]);
    assert!(
        lax.status.success(),
        "without --strict, a dangling reference is only a warning"
    );
    assert!(
        String::from_utf8_lossy(&lax.stderr).contains("Warehouse"),
        "without --strict, the dangling reference must still warn"
    );
}

/// A LinkML YAML schema that declares no `default_range` means
/// `default_range: string` per LinkML's derivation rules, so a rangeless
/// slot is string-typed everywhere — including the validator, which
/// rejects a wrong-kinded value at it exactly as it would under a declared
/// default.
#[test]
fn cli_verify_kind_checks_a_rangeless_slot_via_the_implicit_string_default() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tmp = dir.path().to_path_buf();
    let schema_path = tmp.join("schema.yaml");
    fs::write(
        &schema_path,
        "id: https://example.org/implicit\nname: implicit\nclasses:\n  Event:\n    tree_root: true\n    slots: [events]\n  Item:\n    slots: [id, note]\nslots:\n  id: {identifier: true}\n  events: {range: Item, multivalued: true, inlined_as_list: true}\n  note: {}\n",
    )
    .unwrap();
    let data_path = tmp.join("data.yaml");
    fs::write(&data_path, "events:\n  - id: i1\n    note: 42\n").unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "verify",
            "--schema",
            schema_path.to_str().unwrap(),
            "--data",
            data_path.to_str().unwrap(),
        ])
        .output()
        .expect("panschema");
    assert_eq!(
        out.status.code(),
        FOUND,
        "an integer at an implicitly string-typed slot must not verify clean"
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("expects a string"),
        "the report names the implicit expectation; got:\n{err}"
    );
}

/// A rangeless Turtle property keeps its untyped-slot warning and its
/// `--strict` refusal when the Turtle file is *imported* by a YAML root —
/// the root's default (implicit or declared) never reaches a slot whose
/// own file carries no default, so a mixed schema behaves as the Turtle
/// file does standalone.
#[test]
fn cli_generate_strict_fails_on_a_rangeless_property_in_an_imported_turtle_file() {
    let scratch = tempfile::tempdir().expect("tempdir");
    let tmp = scratch.path();
    fs::write(
        tmp.join("vocab.ttl"),
        r#"
@prefix owl: <http://www.w3.org/2002/07/owl#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix ex: <https://example.org/vocab#> .

ex: a owl:Ontology .
ex:Widget a owl:Class .
ex:label a owl:DatatypeProperty ;
    rdfs:domain ex:Widget .
"#,
    )
    .unwrap();
    let schema_path = tmp.join("root.yaml");
    fs::write(
        &schema_path,
        "id: https://example.org/root\nname: root\nimports:\n  - vocab\n",
    )
    .unwrap();

    let out_path = tmp.join("out");
    let strict = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "generate",
            "--schema",
            schema_path.to_str().unwrap(),
            "--output",
            out_path.to_str().unwrap(),
            "--format",
            "ttl",
            "--strict",
        ])
        .output()
        .expect("panschema");
    assert_eq!(
        strict.status.code(),
        FOUND,
        "--strict must refuse the imported rangeless property"
    );
    assert!(
        String::from_utf8_lossy(&strict.stderr).contains("untyped slot"),
        "the failure must count the untyped slots; got:\n{}",
        String::from_utf8_lossy(&strict.stderr)
    );
}

/// An OWL/Turtle property without `rdfs:range` is an untyped slot like any
/// other: the outputs disagree on what it means, so `--strict` refuses it
/// and the warning's advice covers the Turtle spelling (`rdfs:range`), not
/// only YAML's. Without `--strict` it stays a warning.
#[test]
fn cli_generate_strict_fails_on_a_rangeless_turtle_property() {
    let schema_ttl = r#"
@prefix owl: <http://www.w3.org/2002/07/owl#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix ex: <https://example.org/untyped#> .

ex: a owl:Ontology .
ex:Server a owl:Class .
ex:nickname a owl:DatatypeProperty ;
    rdfs:domain ex:Server .
"#;
    let scratch = tempfile::tempdir().expect("tempdir");
    let tmp = scratch.path();
    let schema_path = tmp.join("schema.ttl");
    fs::write(&schema_path, schema_ttl).unwrap();

    let run = |extra: &[&str]| {
        let out_path = tmp.join("out");
        let mut args = vec![
            "generate",
            "--schema",
            schema_path.to_str().unwrap(),
            "--output",
            out_path.to_str().unwrap(),
            "--format",
            "ttl",
        ];
        args.extend_from_slice(extra);
        Command::new(env!("CARGO_BIN_EXE_panschema"))
            .args(&args)
            .output()
            .expect("panschema")
    };

    let strict = run(&["--strict"]);
    assert_eq!(
        strict.status.code(),
        FOUND,
        "--strict must fail on a rangeless property"
    );
    assert!(
        String::from_utf8_lossy(&strict.stderr).contains("untyped slot"),
        "the failure must count the untyped slots; got:\n{}",
        String::from_utf8_lossy(&strict.stderr)
    );

    let lax = run(&[]);
    assert!(
        lax.status.success(),
        "without --strict, an untyped slot is only a warning"
    );
    let lax_err = String::from_utf8_lossy(&lax.stderr);
    assert!(
        lax_err.contains("nickname") && lax_err.contains("rdfs:range"),
        "the warning must name the slot and the Turtle remediation; got:\n{lax_err}"
    );
}

/// `panschema generate` for a schema whose `unique_keys` names a slot the
/// class doesn't have warns about the unresolved reference — a structural
/// defect that would otherwise render a broken constraint silently. A key
/// naming only real slots produces no such warning.
#[test]
fn cli_generate_warns_unresolved_unique_key_slot() {
    let schema_yaml = r#"
id: https://example.org/unique-key-gap
name: unique_key_gap
default_range: string
classes:
  Offering:
    attributes:
      service_type:
        range: string
    unique_keys:
      k:
        unique_key_slots: [service_type, ghost]
"#;
    let scratch = tempfile::tempdir().expect("tempdir");
    let tmp = scratch.path();
    let schema_path = tmp.join("schema.yaml");
    fs::write(&schema_path, schema_yaml).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args([
            "generate",
            "--schema",
            schema_path.to_str().unwrap(),
            "--output",
            tmp.join("out").to_str().unwrap(),
        ])
        .output()
        .expect("panschema");
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("ghost") && stderr.contains("Offering") && stderr.contains("`k`"),
        "expected a warning naming the unresolved key slot; got:\n{stderr}"
    );
    assert!(
        !stderr.contains("service_type"),
        "a resolved key slot must not warn; got:\n{stderr}"
    );
}

/// `panschema generate` fans out across every populated writer key in
/// `[generate.<name>]` — running `html` and `rust` in one invocation.
#[test]
fn manifest_driven_generate_runs_html_and_rust_for_path_source() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();

    write_sample_pkg(consumer, "sample-pkg");

    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
sample_schema = { path = "./sample-pkg" }

[generate.sample_schema]
html = "docs/"
rust = "src/generated/sample.rs"
"#,
    )
    .expect("write manifest");

    let status = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("generate")
        .current_dir(consumer)
        .status()
        .expect("Failed to execute panschema");
    assert!(status.success(), "panschema exited with error");

    let html_index = consumer.join("docs").join("index.html");
    assert!(
        html_index.exists(),
        "expected html output at {}",
        html_index.display()
    );

    let rust_out = consumer.join("src").join("generated").join("sample.rs");
    assert!(
        rust_out.exists(),
        "expected rust output at {}",
        rust_out.display()
    );
    let body = fs::read_to_string(&rust_out).expect("read generated.rs");
    assert!(
        body.contains("@generated by panschema"),
        "rust output missing generated marker; got:\n{body}"
    );
}

/// `panschema generate` fans out across every writer key configurable in
/// `[generate.<name>]` — not just html/rust — so a consumer gets Postgres
/// DDL, SHACL shapes, the RDF family, and graph JSON from the same manifest
/// that gets its Rust types.
#[test]
fn manifest_driven_generate_runs_every_configured_writer() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();

    write_sample_pkg(consumer, "sample-pkg");

    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
sample_schema = { path = "./sample-pkg" }

[generate.sample_schema]
html = "out/docs/"
rust = "out/schema.rs"
postgres = "out/schema.sql"
shacl = "out/shapes.shacl.ttl"
ttl = "out/schema.ttl"
jsonld = "out/schema.jsonld"
rdfxml = "out/schema.rdf"
ntriples = "out/schema.nt"
graph-json = "out/graph.json"
"#,
    )
    .expect("write manifest");

    let status = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("generate")
        .current_dir(consumer)
        .status()
        .expect("Failed to execute panschema");
    assert!(status.success(), "panschema exited with error");

    // Every configured format lands its file, each carrying a
    // schema-specific token proving real content — not an empty stub.
    let out = consumer.join("out");
    for (rel, needle) in [
        ("docs/index.html", "Person"),
        ("schema.rs", "Person"),
        ("schema.sql", "person"),
        ("shapes.shacl.ttl", "NodeShape"),
        ("schema.ttl", "Person"),
        ("schema.jsonld", "Person"),
        ("schema.rdf", "Person"),
        ("schema.nt", "Person"),
        ("graph.json", "Person"),
    ] {
        let path = out.join(rel);
        let body = fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("expected output at {}: {e}", path.display()));
        assert!(
            body.contains(needle),
            "{rel} missing `{needle}`; got:\n{body}"
        );
    }
}

/// A layering app whose own schema `imports:` a sibling `[schemas]`
/// dependency by name resolves that dependency across the package boundary
/// (not as a local file) and merges it, so the app's generated Rust
/// contains both its own and the imported types.
#[test]
fn manifest_driven_generate_resolves_cross_package_import_by_dependency_name() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();

    // Base package: a Widget class in its own namespace.
    let base = root.join("base-pkg");
    write_pkg(
        &base,
        "base",
        "1.0.0",
        "base.yaml",
        r#"
name: base
id: https://example.org/base
prefixes:
  linkml: https://w3id.org/linkml/
  base: https://example.org/base/
default_range: string
classes:
  Widget:
    attributes:
      label:
        range: string
"#,
    );

    // App package: a Gadget class referencing base's Widget, importing base
    // by its dependency name (the `[schemas]` key), not a local path.
    let app = root.join("app-pkg");
    write_pkg(
        &app,
        "app",
        "1.0.0",
        "app.yaml",
        r#"
name: app
id: https://example.org/app
imports:
  - base
prefixes:
  linkml: https://w3id.org/linkml/
  app: https://example.org/app/
default_range: string
classes:
  Gadget:
    attributes:
      name:
        range: string
      widget:
        range: Widget
"#,
    );

    fs::write(
        root.join("panschema.toml"),
        r#"
[schemas]
app = { path = "./app-pkg" }
base = { path = "./base-pkg" }

[generate.app]
rust = "out/app.rs"
"#,
    )
    .expect("write manifest");

    let status = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("generate")
        .current_dir(root)
        .status()
        .expect("Failed to execute panschema");
    assert!(status.success(), "panschema exited with error");

    let rust_out = root.join("out").join("app.rs");
    let body = fs::read_to_string(&rust_out).expect("read app.rs");
    // The app's own class and the cross-package imported class are both
    // present, and the imported type is Rust-usable (Gadget references it).
    assert!(
        body.contains("struct Gadget"),
        "app's own class missing; got:\n{body}"
    );
    assert!(
        body.contains("struct Widget"),
        "cross-package imported class missing; got:\n{body}"
    );
}

/// An `imports:` entry that is neither a local file nor a declared
/// `[schemas]` dependency fails with a diagnostic that names the entry and
/// points at the package workflow — never a silent drop of the import.
#[test]
fn manifest_driven_generate_diagnoses_undeclared_cross_package_import() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();

    let app = root.join("app-pkg");
    write_pkg(
        &app,
        "app",
        "1.0.0",
        "app.yaml",
        r#"
name: app
id: https://example.org/app
imports:
  - ghost
default_range: string
classes:
  Gadget:
    attributes:
      name:
        range: string
"#,
    );

    fs::write(
        root.join("panschema.toml"),
        r#"
[schemas]
app = { path = "./app-pkg" }

[generate.app]
rust = "out/app.rs"
"#,
    )
    .expect("write manifest");

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("generate")
        .current_dir(root)
        .output()
        .expect("Failed to execute panschema");

    assert_eq!(
        output.status.code(),
        COULD_NOT_RUN,
        "an undeclared import must fail the command, not drop silently"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("ghost"),
        "diagnostic must name the unresolved entry; got:\n{stderr}"
    );
    assert!(
        stderr.contains("panschema fetch") && stderr.contains("[schemas]"),
        "diagnostic must point at the package workflow; got:\n{stderr}"
    );
}

/// A layering app importing two sibling schemas that both import a common
/// base (a diamond) merges every schema once: the app's own classes, both
/// siblings, and the shared base — the base deduplicated, no spurious
/// collision — and cross-import references resolve.
#[test]
fn manifest_driven_generate_merges_a_diamond_of_cross_package_imports() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();

    write_pkg(
        &root.join("base-pkg"),
        "base",
        "1.0.0",
        "base.yaml",
        "name: base\nid: https://example.org/base\ndefault_range: string\n\
         classes:\n  Base:\n    attributes:\n      a:\n        range: string\n",
    );
    // Two siblings, each importing base and referencing Base.
    write_pkg(
        &root.join("dep1-pkg"),
        "dep1",
        "1.0.0",
        "dep1.yaml",
        "name: dep1\nid: https://example.org/dep1\ndefault_range: string\n\
         imports:\n  - base\nclasses:\n  Dep1:\n    attributes:\n      b:\n        range: Base\n",
    );
    write_pkg(
        &root.join("dep2-pkg"),
        "dep2",
        "1.0.0",
        "dep2.yaml",
        "name: dep2\nid: https://example.org/dep2\ndefault_range: string\n\
         imports:\n  - base\nclasses:\n  Dep2:\n    attributes:\n      c:\n        range: Base\n",
    );
    // App imports both siblings and references each.
    write_pkg(
        &root.join("app-pkg"),
        "app",
        "1.0.0",
        "app.yaml",
        "name: app\nid: https://example.org/app\ndefault_range: string\n\
         imports:\n  - dep1\n  - dep2\nclasses:\n  App:\n    attributes:\n      \
         d1:\n        range: Dep1\n      d2:\n        range: Dep2\n",
    );

    fs::write(
        root.join("panschema.toml"),
        r#"
[schemas]
app = { path = "./app-pkg" }
dep1 = { path = "./dep1-pkg" }
dep2 = { path = "./dep2-pkg" }
base = { path = "./base-pkg" }

[generate.app]
rust = "out/app.rs"
"#,
    )
    .expect("write manifest");

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("generate")
        .current_dir(root)
        .output()
        .expect("Failed to execute panschema");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "diamond generate failed; stderr:\n{stderr}"
    );

    let body = fs::read_to_string(root.join("out").join("app.rs")).expect("read app.rs");
    for class in ["struct App", "struct Dep1", "struct Dep2", "struct Base"] {
        assert!(
            body.contains(class),
            "diamond output missing `{class}`; got:\n{body}"
        );
    }
    // The shared base is merged once, not duplicated by the two importers
    // (no class name starts with "Base" other than `Base` itself).
    assert_eq!(
        body.matches("struct Base").count(),
        1,
        "shared base class must appear exactly once; got:\n{body}"
    );
    // A deduplicated diamond is silent — no incompatible-collision warning.
    assert!(
        !stderr.contains("defined differently"),
        "diamond dedup must not warn of a collision; stderr:\n{stderr}"
    );
}

/// Two dependencies that define the same element differently have no
/// principled winner (neither is the importing app), so a merge would be
/// order-dependent. The command must fail, naming both sources and the
/// element — never silently pick one by import order.
#[test]
fn manifest_driven_generate_errors_on_conflicting_cross_package_definitions() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();

    // Two deps define `Shared` incompatibly; neither is the app.
    write_pkg(
        &root.join("dep1-pkg"),
        "dep1",
        "1.0.0",
        "dep1.yaml",
        "name: dep1\nid: https://example.org/dep1\ndefault_range: string\n\
         classes:\n  Shared:\n    description: from dep1\n    attributes:\n      a:\n        range: string\n",
    );
    write_pkg(
        &root.join("dep2-pkg"),
        "dep2",
        "1.0.0",
        "dep2.yaml",
        "name: dep2\nid: https://example.org/dep2\ndefault_range: string\n\
         classes:\n  Shared:\n    description: from dep2 (incompatible)\n    attributes:\n      b:\n        range: integer\n",
    );
    write_pkg(
        &root.join("app-pkg"),
        "app",
        "1.0.0",
        "app.yaml",
        "name: app\nid: https://example.org/app\ndefault_range: string\n\
         imports:\n  - dep1\n  - dep2\nclasses:\n  App:\n    attributes:\n      x:\n        range: string\n",
    );

    fs::write(
        root.join("panschema.toml"),
        r#"
[schemas]
app = { path = "./app-pkg" }
dep1 = { path = "./dep1-pkg" }
dep2 = { path = "./dep2-pkg" }

[generate.app]
rust = "out/app.rs"
"#,
    )
    .expect("write manifest");

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("generate")
        .current_dir(root)
        .output()
        .expect("Failed to execute panschema");

    assert_eq!(
        output.status.code(),
        COULD_NOT_RUN,
        "a dep-vs-dep definitional conflict must fail, not silently pick by import order"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Shared"),
        "error must name the conflicting element; got:\n{stderr}"
    );
    assert!(
        stderr.contains("dep1.yaml") && stderr.contains("dep2.yaml"),
        "error must name both conflicting sources; got:\n{stderr}"
    );
}

/// `panschema generate` with only a `rust` writer (no `html`) still
/// produces the rust file. Locks in the fan-out is independent per writer.
#[test]
fn manifest_driven_generate_runs_rust_writer_alone() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();

    write_sample_pkg(consumer, "sample-pkg");

    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
sample_schema = { path = "./sample-pkg" }

[generate.sample_schema]
rust = "sample.rs"
"#,
    )
    .expect("write manifest");

    let status = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("generate")
        .current_dir(consumer)
        .status()
        .expect("Failed to execute panschema");
    assert!(status.success());

    let rust_out = consumer.join("sample.rs");
    assert!(
        rust_out.exists(),
        "rust output missing at {}",
        rust_out.display()
    );
    let body = fs::read_to_string(&rust_out).expect("read sample.rs");
    assert!(body.contains("@generated by panschema"));
    assert!(body.contains("Schema: sample_schema"));
}

/// `rust_time = "jiff"` in the manifest maps the generated module's
/// temporal fields to jiff types; an unsupported value fails the run
/// with a message naming the key, never a silent chrono fallback.
#[test]
fn manifest_rust_time_selects_the_jiff_mapping_and_rejects_typos() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();

    let pkg = consumer.join("temporal-pkg");
    write_pkg(
        &pkg,
        "temporal",
        "1.0.0",
        "temporal.yaml",
        "name: temporal\nid: https://example.org/temporal\nclasses:\n  Event:\n    attributes:\n      id:\n        identifier: true\n        range: string\n      at:\n        range: datetime\n",
    );

    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
temporal = { path = "./temporal-pkg" }

[generate.temporal]
rust = "temporal.rs"
rust_time = "jiff"
"#,
    )
    .expect("write manifest");

    let status = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("generate")
        .current_dir(consumer)
        .status()
        .expect("Failed to execute panschema");
    assert!(status.success());
    let body = fs::read_to_string(consumer.join("temporal.rs")).expect("read temporal.rs");
    assert!(
        body.contains("jiff::Timestamp"),
        "datetime must map to jiff::Timestamp; got:\n{body}"
    );
    assert!(
        !body.contains("chrono::"),
        "no chrono type in a jiff module"
    );

    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
temporal = { path = "./temporal-pkg" }

[generate.temporal]
rust = "temporal.rs"
rust_time = "chrono2"
"#,
    )
    .expect("rewrite manifest");
    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("generate")
        .current_dir(consumer)
        .output()
        .expect("Failed to execute panschema");
    assert_eq!(
        output.status.code(),
        COULD_NOT_RUN,
        "a typo'd rust_time must fail the run"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("rust_time") && stderr.contains("chrono2"),
        "the error names the key and the bad value; got: {stderr}"
    );
}

/// `generate --check` is the committed-codegen drift gate: it compares a
/// fresh generation against every declared output byte-for-byte, exits 1
/// naming what drifted, and writes nothing — a tampered output
/// stays tampered, and a missing one stays missing.
#[test]
fn generate_check_reports_drift_without_writing() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    write_sample_pkg(consumer, "sample-pkg");
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
sample_schema = { path = "./sample-pkg" }

[generate.sample_schema]
rust = "sample.rs"
"#,
    )
    .expect("write manifest");

    let check = |dir: &Path| {
        Command::new(env!("CARGO_BIN_EXE_panschema"))
            .args(["generate", "--check"])
            .current_dir(dir)
            .output()
            .expect("run panschema generate --check")
    };

    // Missing output: drift.
    let out = check(consumer);
    assert_eq!(
        out.status.code(),
        FOUND,
        "a missing declared output is drift; stderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Freshly generated: clean.
    let status = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("generate")
        .current_dir(consumer)
        .status()
        .expect("run panschema generate");
    assert!(status.success());
    let out = check(consumer);
    assert!(
        out.status.success(),
        "an up-to-date output passes --check; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Tampered output: drift, named, and not rewritten.
    let rust_out = consumer.join("sample.rs");
    let tampered = format!(
        "{}\n// local edit\n",
        fs::read_to_string(&rust_out).unwrap()
    );
    fs::write(&rust_out, &tampered).expect("tamper output");
    let out = check(consumer);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        FOUND,
        "a tampered output is drift; stderr:\n{stderr}"
    );
    assert!(
        stderr.contains("sample.rs"),
        "the drifted file is named; got: {stderr}"
    );
    assert_eq!(
        fs::read_to_string(&rust_out).expect("read back"),
        tampered,
        "--check must not rewrite the output"
    );

    // The single-schema form checks its one output the same way.
    let flag_generate = |extra: &[&str]| {
        let base = [
            "generate",
            "--schema",
            "sample-pkg/sample_schema.yaml",
            "--format",
            "rust",
            "--output",
            "flag.rs",
        ];
        run_in(consumer, &[&base[..], extra].concat())
    };
    assert!(
        flag_generate(&[]).status.success(),
        "generate --schema writes flag.rs"
    );
    let out = flag_generate(&["--check"]);
    assert!(
        out.status.success(),
        "an up-to-date output passes --check; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let flag_out = consumer.join("flag.rs");
    fs::write(&flag_out, "// stale\n").expect("stale the output");
    let out = flag_generate(&["--check"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        (
            out.status.code(),
            stderr.contains("flag.rs"),
            fs::read_to_string(&flag_out).expect("read back").as_str()
        ),
        (FOUND, true, "// stale\n"),
        "(exit code, names the output, leaves the output) for a stale output; stderr:\n{stderr}"
    );
}

/// A package whose main file imports a local file and `linkml:types`.
fn write_importing_pkg(pkg: &Path, name: &str) {
    write_pkg(
        pkg,
        name,
        "1.0.0",
        "main.yaml",
        &format!(
            "name: {name}\nid: https://example.org/{name}\ndefault_prefix: {name}\n\
             prefixes:\n  {name}: https://example.org/{name}/\n\
             imports:\n  - linkml:types\n  - parts\n\
             classes:\n  Assembly:\n    attributes:\n      part:\n        range: Part\n"
        ),
    );
    fs::write(
        pkg.join("parts.yaml"),
        "name: parts\nid: https://example.org/parts\ndefault_prefix: parts\n\
         prefixes:\n  parts: https://example.org/parts/\n\
         classes:\n  Part: {}\n",
    )
    .expect("write import");
}

/// `linkml_schema` writes the entry's schema with its imports merged: the
/// file loads standalone to what the split schema loads to, a rerun writes
/// the same bytes, and `generate --check` reports a stale copy.
#[test]
fn linkml_schema_writes_a_merged_schema_that_loads_standalone() {
    use panschema::yaml_reader::YamlReader;

    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    write_importing_pkg(&consumer.join("parts-pkg"), "assembly");
    fs::write(
        consumer.join("panschema.toml"),
        "[schemas]\nassembly = { path = \"./parts-pkg\" }\n\n\
         [generate.assembly]\nlinkml_schema = \"schemas/merged.yaml\"\n",
    )
    .expect("write manifest");
    fs::write(consumer.join("data.yaml"), "").expect("write data");
    let merged_path = consumer.join("schemas").join("merged.yaml");

    let check = run_in(consumer, &["generate", "--check"]);
    assert_eq!(
        (check.status.code(), !merged_path.exists()),
        (FOUND, true),
        "a missing merged schema is drift, and --check does not write it"
    );
    let out = run_generate_in(consumer);
    assert!(
        out.status.success(),
        "generate: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let first = fs::read(&merged_path).expect("the merged schema is written");

    let load = |schema: &Path| {
        panschema_model::load_dataset(schema, &consumer.join("data.yaml"), &YamlReader::new())
            .expect("load")
            .schema
    };
    let merged = load(&merged_path);
    let unmerged = load(&consumer.join("parts-pkg").join("main.yaml"));
    assert_eq!(
        (&merged.classes, &merged.slots, &merged.enums, &merged.types),
        (
            &unmerged.classes,
            &unmerged.slots,
            &unmerged.enums,
            &unmerged.types
        )
    );

    let out = run_generate_in(consumer);
    assert!(out.status.success());
    assert_eq!(
        fs::read(&merged_path).unwrap(),
        first,
        "a rerun writes the same bytes"
    );
    let check = run_in(consumer, &["generate", "--check"]);
    assert!(
        check.status.success(),
        "an up-to-date merged schema passes --check: {}",
        String::from_utf8_lossy(&check.stderr)
    );
    fs::write(&merged_path, "name: stale\n").expect("tamper");
    let check = run_in(consumer, &["generate", "--check"]);
    assert_eq!(
        (
            check.status.code(),
            String::from_utf8_lossy(&check.stderr).contains("merged.yaml")
        ),
        (FOUND, true),
        "a stale merged schema is drift, named: {}",
        String::from_utf8_lossy(&check.stderr)
    );
    assert_eq!(fs::read_to_string(&merged_path).unwrap(), "name: stale\n");
}

/// A `github:` dependency's merged schema is read from the extraction its
/// lock pins, imports and all.
#[test]
fn linkml_schema_merges_a_github_dependency_from_its_extraction() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path().join("consumer");
    fs::create_dir_all(&consumer).expect("mkdir consumer");
    let cache = tmp.path().join("cache");
    write_importing_pkg(
        &cache
            .join("github/test-owner/assembly/1.0.0")
            .join("assembly-1.0.0"),
        "assembly",
    );
    fs::write(
        consumer.join("panschema.toml"),
        "[schemas]\nassembly = { source = \"github:test-owner/assembly\", version = \"1.0.0\" }\n\n\
         [generate.assembly]\nlinkml_schema = \"merged.yaml\"\n",
    )
    .expect("write manifest");

    let fetch = run_with_cache(&consumer, &cache, &["fetch"]);
    assert!(
        fetch.status.success(),
        "fetch: {}",
        String::from_utf8_lossy(&fetch.stderr)
    );
    let generate = run_with_cache(&consumer, &cache, &["generate"]);
    assert!(
        generate.status.success(),
        "generate: {}",
        String::from_utf8_lossy(&generate.stderr)
    );
    let merged = panschema::import_resolve::load_schema(
        &consumer.join("merged.yaml"),
        &panschema::yaml_reader::YamlReader::new(),
    )
    .expect("the merged schema loads standalone")
    .schema;
    assert_eq!(
        (
            merged.classes.contains_key("Assembly"),
            merged
                .classes
                .get("Part")
                .and_then(|part| part.class_uri.as_deref()),
        ),
        (true, Some("https://example.org/parts/Part")),
        "the extraction's main file and its import are merged"
    );
}

/// The manager flow (fetch/fetch --check/generate) dispatches input files by
/// extension to the same readers as `--input`. This proves a `.ttl`
/// schema flows end-to-end through the manager, not just YAML.
#[test]
fn manifest_flow_handles_ttl_input() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path().join("consumer");
    fs::create_dir_all(&consumer).expect("mkdir consumer");
    // A pinned package whose main file is `.ttl`, so fetch and --check
    // checksum a non-YAML main file and generate reads it through OwlReader.
    let cache = tmp.path().join("cache");
    seed_github_pkg(
        &cache,
        "test-owner",
        "reference",
        "1.0.0",
        "reference.ttl",
        &fs::read_to_string("tests/fixtures/reference.ttl").expect("read reference.ttl"),
    );
    fs::write(
        consumer.join("panschema.toml"),
        "[schemas]\nreference = { source = \"github:test-owner/reference\", version = \"1.0.0\" }\n\n[generate.reference]\nhtml = \"docs/\"\n",
    )
    .expect("write manifest");
    let fetch = run_with_cache(&consumer, &cache, &["fetch"]);
    assert!(
        fetch.status.success(),
        "fetch of a .ttl pin: {}",
        String::from_utf8_lossy(&fetch.stderr)
    );
    assert!(
        fs::read_to_string(consumer.join("panschema.lock"))
            .expect("lockfile")
            .contains("sha256:"),
        "the .ttl main file is checksummed"
    );
    let check = run_with_cache(&consumer, &cache, &["fetch", "--check"]);
    assert!(
        check.status.success(),
        "fetch --check of a .ttl pin: {}",
        String::from_utf8_lossy(&check.stderr)
    );
    let generate = run_with_cache(&consumer, &cache, &["generate"]);
    assert!(
        generate.status.success(),
        "generate from a .ttl pin: {}",
        String::from_utf8_lossy(&generate.stderr)
    );
    let html = fs::read_to_string(consumer.join("docs").join("index.html"))
        .expect("read generated index.html");
    assert!(
        html.contains("panschema Reference Ontology"),
        "TTL-sourced HTML missing reference ontology title"
    );
}

/// Manifest mode errors clearly when a `path:` schema doesn't exist.
#[test]
fn manifest_driven_generate_errors_on_missing_path() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
ghost = { path = "./does-not-exist" }

[generate.ghost]
html = "docs/"
"#,
    )
    .expect("write manifest");

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("generate")
        .current_dir(consumer)
        .output()
        .expect("Failed to execute panschema");
    assert_eq!(
        output.status.code(),
        COULD_NOT_RUN,
        "panschema should have failed on missing path"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("schema `ghost`: package path") && stderr.contains("does not exist"),
        "stderr should name the schema and say its path does not exist; got: {stderr}"
    );
}

/// A path-source package without `panschema-publish.toml` should error
/// at resolve time (not just at fetch time).
#[test]
fn manifest_path_source_errors_on_missing_publish_toml() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    let pkg = consumer.join("naked-pkg");
    fs::create_dir_all(&pkg).expect("mkdir");
    fs::write(pkg.join("schema.yaml"), "name: x\n").expect("write yaml");
    // Note: no panschema-publish.toml.

    fs::write(
        consumer.join("panschema.toml"),
        r#"
[schemas]
x = { path = "./naked-pkg" }
"#,
    )
    .expect("write manifest");

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("fetch")
        .current_dir(consumer)
        .output()
        .expect("panschema");
    assert_eq!(
        output.status.code(),
        COULD_NOT_RUN,
        "a path source without a publish file cannot run; stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("panschema-publish.toml"),
        "stderr should mention the missing publish file: {stderr}"
    );
}

// ---------------------------------------------------------------------
// `panschema add` CLI tests
//
// Path-source flow is exercised here via CLI subprocess; github-source
// flow lives at the lib level in `panschema::source::tests` (needs
// TarballSource trait injection, which CLI subprocesses can't do).
// ---------------------------------------------------------------------

/// Lay an extracted package into a local cache tree so
/// `github:<owner>/<repo>` at `version` resolves offline through
/// `PANSCHEMA_CACHE_ROOT`.
fn seed_github_pkg(
    cache_root: &Path,
    owner: &str,
    repo: &str,
    version: &str,
    main: &str,
    body: &str,
) {
    let pkg = cache_root
        .join("github")
        .join(owner)
        .join(repo)
        .join(version)
        .join(format!("{repo}-{version}"));
    write_pkg(&pkg, repo, version, main, body);
}

fn run_with_cache(consumer: &Path, cache_root: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args(args)
        .current_dir(consumer)
        .env("PANSCHEMA_CACHE_ROOT", cache_root)
        .output()
        .expect("run panschema")
}

/// A sandbox or corporate network reaches GitHub only through the proxy
/// named in `HTTPS_PROXY`; a fetch that resolves the host itself fails
/// there at DNS.
#[test]
fn fetch_tunnels_through_the_https_proxy_from_the_environment() {
    use std::io::{BufRead, BufReader, Write};

    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path().join("consumer");
    fs::create_dir_all(&consumer).expect("mkdir consumer");
    fs::write(
        consumer.join("panschema.toml"),
        "[schemas]\nx = { source = \"github:proxy-probe/x\", version = \"1.0.0\" }\n",
    )
    .expect("write manifest");

    let proxy = std::net::TcpListener::bind("127.0.0.1:0").expect("bind proxy");
    let proxy_url = format!("http://{}", proxy.local_addr().expect("proxy addr"));
    let (seen, request_line) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (stream, _) = proxy.accept().expect("accept");
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).expect("read request line");
        // Sent before replying: fetch waits for the reply, so by the time
        // the child exits the line is already in the channel.
        seen.send(line.trim_end().to_string()).expect("send");
        reader
            .get_mut()
            .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
            .expect("reply");
    });

    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("fetch")
        .current_dir(&consumer)
        .env("PANSCHEMA_CACHE_ROOT", tmp.path().join("cache"))
        // Read ahead of `HTTPS_PROXY`, so an inherited one would win.
        .env_remove("ALL_PROXY")
        .env_remove("all_proxy")
        .env("HTTPS_PROXY", &proxy_url)
        .output()
        .expect("run panschema");

    assert_eq!(
        request_line.try_recv().ok().as_deref(),
        Some("CONNECT codeload.github.com:443 HTTP/1.1"),
        "fetch should open its tunnel through {proxy_url}; stderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

const CONTRACT_PIN: &str =
    "contract = { source = \"github:test-owner/contract\", version = \"1.0.0\" }";
const OTHER_PIN: &str = "other = { source = \"github:test-owner/other\", version = \"2.0.0\" }";
const CONTRACT_BODY: &str = "id: https://x/contract\nname: contract\n";

/// A consumer directory beside a cache root seeded with `contract` 1.0.0,
/// its manifest pinning that one dependency.
fn pinned_consumer(tmp: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let consumer = tmp.join("consumer");
    fs::create_dir_all(&consumer).expect("mkdir consumer");
    let cache = tmp.join("cache");
    seed_github_pkg(
        &cache,
        "test-owner",
        "contract",
        "1.0.0",
        "schema.yaml",
        CONTRACT_BODY,
    );
    fs::write(
        consumer.join("panschema.toml"),
        format!("[schemas]\n{CONTRACT_PIN}\n"),
    )
    .expect("write manifest");
    (consumer, cache)
}

fn seed_other(cache: &Path) {
    seed_github_pkg(
        cache,
        "test-owner",
        "other",
        "2.0.0",
        "schema.yaml",
        "id: https://x/other\nname: other\n",
    );
}

#[test]
fn fetch_locks_pins_and_fetch_check_accepts_them() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (consumer, cache) = pinned_consumer(tmp.path());
    seed_other(&cache);
    fs::write(
        consumer.join("panschema.toml"),
        format!("[schemas]\n{CONTRACT_PIN}\n{OTHER_PIN}\n"),
    )
    .expect("write manifest");

    let fetch = run_with_cache(&consumer, &cache, &["fetch"]);
    assert!(
        fetch.status.success(),
        "fetch: {}",
        String::from_utf8_lossy(&fetch.stderr)
    );
    let lock = fs::read_to_string(consumer.join("panschema.lock")).expect("lockfile");
    assert!(
        lock.contains("name = \"contract\"") && lock.contains("name = \"other\""),
        "every pin is locked: {lock}"
    );
    assert!(
        lock.contains("version = \"1.0.0\""),
        "the lock records the package version: {lock}"
    );
    assert!(
        lock.contains("sha256:"),
        "the lock records a checksum: {lock}"
    );
    assert_eq!(
        lock.matches("package_checksum = \"sha256:").count(),
        2,
        "every pin records a package checksum: {lock}"
    );

    let check = run_with_cache(&consumer, &cache, &["fetch", "--check"]);
    assert!(
        check.status.success(),
        "a fresh lockfile passes: {}",
        String::from_utf8_lossy(&check.stderr)
    );
}

#[test]
fn fetch_check_detects_pin_drift_and_never_rewrites_the_lockfile() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (consumer, cache) = pinned_consumer(tmp.path());
    assert!(
        run_with_cache(&consumer, &cache, &["fetch"])
            .status
            .success()
    );
    let lock_path = consumer.join("panschema.lock");
    let locked = fs::read_to_string(&lock_path).expect("lockfile");
    let manifest_path = consumer.join("panschema.toml");
    let manifest = fs::read_to_string(&manifest_path).expect("manifest");

    seed_github_pkg(
        &cache,
        "test-owner",
        "contract",
        "1.1.0",
        "schema.yaml",
        CONTRACT_BODY,
    );
    fs::write(&manifest_path, manifest.replace("1.0.0", "1.1.0")).expect("bump pin");
    let check = run_with_cache(&consumer, &cache, &["fetch", "--check"]);
    let stderr = String::from_utf8_lossy(&check.stderr);
    assert_eq!(
        (
            check.status.code(),
            stderr.contains("lockfile records version")
        ),
        (FOUND, true),
        "a pin moved without a re-fetch is drift; got: {stderr}"
    );

    seed_github_pkg(
        &cache,
        "other-owner",
        "contract",
        "1.0.0",
        "schema.yaml",
        CONTRACT_BODY,
    );
    fs::write(
        &manifest_path,
        manifest.replace("test-owner", "other-owner"),
    )
    .expect("repoint pin");
    let check = run_with_cache(&consumer, &cache, &["fetch", "--check"]);
    let stderr = String::from_utf8_lossy(&check.stderr);
    assert_eq!(
        (
            check.status.code(),
            stderr.contains("lockfile records source")
        ),
        (FOUND, true),
        "a repointed pin is drift even when the bytes agree; got: {stderr}"
    );
    fs::write(&manifest_path, &manifest).expect("restore manifest");

    seed_github_pkg(
        &cache,
        "test-owner",
        "contract",
        "1.0.0",
        "schema.yaml",
        "id: https://x/contract\nname: contract\n# tampered\n",
    );
    let check = run_with_cache(&consumer, &cache, &["fetch", "--check"]);
    let stderr = String::from_utf8_lossy(&check.stderr);
    assert_eq!(
        (
            check.status.code(),
            stderr.contains("`contract`: lockfile has sha256:")
        ),
        (FOUND, true),
        "cached content that no longer matches the pin is drift, by name; got: {stderr}"
    );

    seed_github_pkg(
        &cache,
        "test-owner",
        "contract",
        "1.0.0",
        "schema.yaml",
        CONTRACT_BODY,
    );
    fs::write(
        cache.join("github/test-owner/contract/1.0.0/contract-1.0.0/common.yaml"),
        "name: common\n",
    )
    .expect("add a file beside the main schema");
    let check = run_with_cache(&consumer, &cache, &["fetch", "--check"]);
    let stderr = String::from_utf8_lossy(&check.stderr);
    assert_eq!(
        (
            check.status.code(),
            stderr.contains("`contract`: lockfile has package sha256:")
                && !stderr.contains("`contract`: lockfile has sha256:")
        ),
        (FOUND, true),
        "a changed file beside an intact main schema is package drift, and only that; \
         got: {stderr}"
    );
    assert_eq!(
        fs::read_to_string(&lock_path).expect("lockfile"),
        locked,
        "`fetch --check` never rewrites the lockfile, even on drift"
    );

    // Bare `verify` is conformance, not the lockfile: the drifted pin leaves
    // it green and silent about the lock.
    let verify = run_with_cache(&consumer, &cache, &["verify"]);
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&verify.stdout),
        String::from_utf8_lossy(&verify.stderr)
    );
    assert!(
        verify.status.success() && !combined.contains("lockfile") && !combined.contains("drift"),
        "bare `verify` runs conformance and ignores the lockfile; got: {combined}"
    );
}

/// `fetch` re-downloads a pin whose cache no longer matches the lock rather
/// than locking the edit; with the download unreachable (a proxy on a dead
/// port), it fails and leaves both the lock and the cached copy as they were.
#[test]
fn fetch_never_locks_an_edited_cache() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (consumer, cache) = pinned_consumer(tmp.path());
    assert!(
        run_with_cache(&consumer, &cache, &["fetch"])
            .status
            .success()
    );
    let lock_path = consumer.join("panschema.lock");
    let locked = fs::read_to_string(&lock_path).expect("lockfile");
    let edited = cache.join("github/test-owner/contract/1.0.0/contract-1.0.0/common.yaml");
    fs::write(&edited, "name: edited\n").expect("edit the cache");

    let fetch = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("fetch")
        .current_dir(&consumer)
        .env("PANSCHEMA_CACHE_ROOT", &cache)
        .env("ALL_PROXY", "http://127.0.0.1:9")
        .env("HTTPS_PROXY", "http://127.0.0.1:9")
        .output()
        .expect("run panschema");
    let stderr = String::from_utf8_lossy(&fetch.stderr);
    assert_eq!(
        (
            fetch.status.code(),
            stderr.contains("network error fetching test-owner/contract")
        ),
        (COULD_NOT_RUN, true),
        "an edited cache is downloaded again, and when that fails so does the fetch; got: {stderr}"
    );
    assert_eq!(
        fs::read_to_string(&lock_path).expect("lockfile"),
        locked,
        "the lockfile keeps the content it recorded"
    );
    assert_eq!(
        fs::read_to_string(&edited).expect("cached file"),
        "name: edited\n",
        "the cached copy is left as it was"
    );
}

#[test]
fn fetch_check_detects_pins_missing_from_or_stale_in_the_lockfile() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (consumer, cache) = pinned_consumer(tmp.path());
    assert!(
        run_with_cache(&consumer, &cache, &["fetch"])
            .status
            .success()
    );

    seed_other(&cache);
    fs::write(
        consumer.join("panschema.toml"),
        format!("[schemas]\n{CONTRACT_PIN}\n{OTHER_PIN}\n"),
    )
    .expect("add a pin without re-fetching");
    let check = run_with_cache(&consumer, &cache, &["fetch", "--check"]);
    let stderr = String::from_utf8_lossy(&check.stderr);
    assert_eq!(
        (
            check.status.code(),
            stderr.contains("`other`: in manifest but not in lockfile")
        ),
        (FOUND, true),
        "a pin the lockfile does not record is named, with the fix; got: {stderr}"
    );

    assert!(
        run_with_cache(&consumer, &cache, &["fetch"])
            .status
            .success()
    );
    fs::write(
        consumer.join("panschema.toml"),
        format!("[schemas]\n{CONTRACT_PIN}\n"),
    )
    .expect("drop a pin without re-fetching");
    let check = run_with_cache(&consumer, &cache, &["fetch", "--check"]);
    let stderr = String::from_utf8_lossy(&check.stderr);
    assert_eq!(
        (
            check.status.code(),
            stderr.contains("`other`") && stderr.contains("stale")
        ),
        (FOUND, true),
        "a locked pin the manifest dropped is stale; got: {stderr}"
    );
}

/// Own package at the root, a sibling checkout beside it, one pin.
#[test]
fn fetch_check_verifies_pins_and_leaves_path_sources_to_the_working_tree() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (consumer, cache) = pinned_consumer(tmp.path());
    write_pkg(
        &consumer,
        "own_schema",
        "0.1.0",
        "own.yaml",
        "id: https://x/own\nname: own\n",
    );
    let sibling = consumer.join("sibling-pkg");
    write_pkg(
        &sibling,
        "sibling_schema",
        "1.0.0",
        "schema.yaml",
        "id: https://x/sib\nname: sib\n",
    );
    let manifest = format!(
        "[schemas]\nown = {{ path = \".\" }}\nsibling = {{ path = \"./sibling-pkg\" }}\n{CONTRACT_PIN}\n"
    );
    fs::write(consumer.join("panschema.toml"), &manifest).expect("write manifest");

    let fetch = run_with_cache(&consumer, &cache, &["fetch"]);
    assert!(
        fetch.status.success(),
        "fetch: {}",
        String::from_utf8_lossy(&fetch.stderr)
    );
    let lock = fs::read_to_string(consumer.join("panschema.lock")).expect("lockfile");
    assert!(
        lock.contains("name = \"contract\""),
        "the pin is locked: {lock}"
    );
    assert!(
        !lock.contains("name = \"own\"") && !lock.contains("name = \"sibling\""),
        "path sources carry no pin and are not locked: {lock}"
    );

    fs::write(
        consumer.join("own.yaml"),
        "id: https://x/own\nname: own\n# authoring edit\n",
    )
    .expect("edit own");
    fs::write(
        sibling.join("schema.yaml"),
        "id: https://x/sib\nname: sib\n# sibling edit\n",
    )
    .expect("edit sibling");
    let check = run_with_cache(&consumer, &cache, &["fetch", "--check"]);
    assert!(
        check.status.success(),
        "editing a path source is not drift; got: {}",
        String::from_utf8_lossy(&check.stderr)
    );

    seed_github_pkg(
        &cache,
        "test-owner",
        "contract",
        "1.0.0",
        "schema.yaml",
        "id: https://x/contract\nname: contract\n# tampered\n",
    );
    let check = run_with_cache(&consumer, &cache, &["fetch", "--check"]);
    let stderr = String::from_utf8_lossy(&check.stderr);
    assert_eq!(
        (
            check.status.code(),
            stderr.contains("`contract`: lockfile has sha256:")
        ),
        (FOUND, true),
        "the pin is still verified, by name; got: {stderr}"
    );
    seed_github_pkg(
        &cache,
        "test-owner",
        "contract",
        "1.0.0",
        "schema.yaml",
        CONTRACT_BODY,
    );

    fs::remove_file(sibling.join("panschema-publish.toml")).expect("break the sibling package");
    let check = run_with_cache(&consumer, &cache, &["fetch", "--check"]);
    let stderr = String::from_utf8_lossy(&check.stderr);
    assert_eq!(
        (check.status.code(), stderr.contains("`sibling`")),
        (COULD_NOT_RUN, true),
        "every entry is still resolved, so a broken path source fails the check; got: {stderr}"
    );
    write_pkg(
        &sibling,
        "sibling_schema",
        "1.0.0",
        "schema.yaml",
        "id: https://x/sib\nname: sib\n",
    );

    fs::write(
        consumer.join("panschema.toml"),
        manifest.replace(
            "own = { path = \".\" }",
            "own = { path = \".\", version = \"0.1.0\" }",
        ),
    )
    .expect("malform the own entry");
    let fetch = run_with_cache(&consumer, &cache, &["fetch"]);
    let stderr = String::from_utf8_lossy(&fetch.stderr);
    assert_eq!(
        (fetch.status.code(), stderr.contains("`version`")),
        (COULD_NOT_RUN, true),
        "a malformed entry fails `fetch` the same way it fails `generate`; got: {stderr}"
    );
}

#[test]
fn fetch_check_reads_lockfile_entries_by_what_they_record() {
    use panschema::lockfile::{LockEntry, Lockfile};
    let tmp = tempfile::tempdir().expect("tempdir");
    let (consumer, cache) = pinned_consumer(tmp.path());
    write_pkg(
        &consumer.join("sibling-pkg"),
        "sibling_schema",
        "1.0.0",
        "schema.yaml",
        "id: https://x/sib\nname: sib\n",
    );
    let manifest_path = consumer.join("panschema.toml");
    let manifest = format!("[schemas]\nsibling = {{ path = \"./sibling-pkg\" }}\n{CONTRACT_PIN}\n");
    fs::write(&manifest_path, &manifest).expect("write manifest");
    assert!(
        run_with_cache(&consumer, &cache, &["fetch"])
            .status
            .success()
    );
    let lock_path = consumer.join("panschema.lock");
    let good = Lockfile::from_path(&lock_path).expect("lockfile");
    let path_entry = |name: &str| LockEntry {
        name: name.into(),
        version: Some("1.0.0".into()),
        source: "path:./sibling-pkg".into(),
        revision: None,
        checksum: "sha256:0".into(),
        package_checksum: None,
    };

    let mut lock = good.clone();
    lock.entries[0].package_checksum = None;
    lock.write_to_path(&lock_path).expect("write lockfile");
    let check = run_with_cache(&consumer, &cache, &["fetch", "--check"]);
    let stderr = String::from_utf8_lossy(&check.stderr);
    assert!(
        check.status.success()
            && stderr.contains("`contract`")
            && stderr.contains("package checksum")
            && stderr.contains("panschema fetch"),
        "an entry written before package checksums passes on its main file, with a note \
         naming the re-fetch; got: {stderr}"
    );

    let mut lock = good.clone();
    lock.entries.push(path_entry("sibling"));
    lock.write_to_path(&lock_path).expect("write lockfile");
    let check = run_with_cache(&consumer, &cache, &["fetch", "--check"]);
    let stderr = String::from_utf8_lossy(&check.stderr);
    assert!(
        check.status.success()
            && stderr.contains("`sibling`")
            && stderr.contains("panschema fetch"),
        "an entry recording a path source is a leftover to drop, not drift; got: {stderr}"
    );

    Lockfile {
        entries: vec![path_entry("contract")],
    }
    .write_to_path(&lock_path)
    .expect("write lockfile");
    let check = run_with_cache(&consumer, &cache, &["fetch", "--check"]);
    let stderr = String::from_utf8_lossy(&check.stderr);
    assert_eq!(
        (
            check.status.code(),
            stderr.contains("`contract`: in manifest but not in lockfile")
        ),
        (FOUND, true),
        "a leftover under a pinned name does not stand in for the pin; got: {stderr}"
    );
    assert!(
        !stderr.contains("lockfile has sha256:"),
        "nothing is compared against a leftover; got: {stderr}"
    );

    good.write_to_path(&lock_path).expect("restore lockfile");
    fs::write(
        &manifest_path,
        manifest.replace(", version = \"1.0.0\"", ""),
    )
    .expect("malform the pin");
    let check = run_with_cache(&consumer, &cache, &["fetch", "--check"]);
    let stderr = String::from_utf8_lossy(&check.stderr);
    assert_eq!(
        (
            check.status.code(),
            stderr.contains("`version`") && !stderr.contains("path source")
        ),
        (COULD_NOT_RUN, true),
        "a malformed pin fails with its own error, not a fabricated one; got: {stderr}"
    );

    fs::write(&manifest_path, "[schemas]\nsibling = { path = \"./sibling-pkg\" }\ncontract = { path = \"./sibling-pkg\" }\n")
        .expect("repoint the pin to a path source");
    let check = run_with_cache(&consumer, &cache, &["fetch", "--check"]);
    let stderr = String::from_utf8_lossy(&check.stderr);
    assert_eq!(
        (
            check.status.code(),
            stderr.contains("`contract`: lockfile records source `github:test-owner/contract`")
        ),
        (FOUND, true),
        "a lockfile pin the manifest no longer pins is drift; got: {stderr}"
    );
}

#[test]
fn a_manifest_with_no_pins_needs_no_lockfile() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    write_pkg(
        consumer,
        "own_schema",
        "0.1.0",
        "own.yaml",
        "id: https://x/own\nname: own\n",
    );
    fs::write(
        consumer.join("panschema.toml"),
        "[schemas]\nown = { path = \".\" }\n",
    )
    .expect("write manifest");

    let check = run_in(consumer, &["fetch", "--check"]);
    let out = String::from_utf8_lossy(&check.stdout);
    assert!(
        check.status.success() && out.contains("no pinned dependencies"),
        "nothing to check is a pass, and says so; stdout: {out}; stderr: {}",
        String::from_utf8_lossy(&check.stderr)
    );

    let lock_path = consumer.join("panschema.lock");
    fs::write(&lock_path, "not a lockfile [[\n").expect("an unreadable leftover");
    let check = run_in(consumer, &["fetch", "--check"]);
    let stderr = String::from_utf8_lossy(&check.stderr);
    assert!(
        check.status.success() && stderr.contains("panschema fetch"),
        "with nothing to check, an unreadable leftover is named with the fix, not failed; got: {stderr}"
    );

    let fetch = run_in(consumer, &["fetch"]);
    let out = String::from_utf8_lossy(&fetch.stdout);
    assert!(
        fetch.status.success() && !lock_path.exists() && out.contains("removed"),
        "`fetch` with nothing to pin writes no lockfile and removes a leftover, saying so; stdout: {out}"
    );
}

#[test]
fn fetch_check_reports_a_missing_lockfile_as_drift_when_pins_are_declared() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (consumer, cache) = pinned_consumer(tmp.path());
    let check = run_with_cache(&consumer, &cache, &["fetch", "--check"]);
    let stderr = String::from_utf8_lossy(&check.stderr);
    assert_eq!(
        (
            check.status.code(),
            stderr.contains("panschema.lock") && stderr.contains("fetch")
        ),
        (FOUND, true),
        "a missing lockfile names itself and the fix; got: {stderr}"
    );
}

#[test]
fn add_path_source_updates_manifest_without_locking() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    write_sample_pkg(consumer, "sample-pkg");
    fs::write(consumer.join("panschema.toml"), "[schemas]\n").expect("write manifest");
    let lock_path = consumer.join("panschema.lock");
    fs::write(&lock_path, "").expect("a leftover lockfile");
    let out = run_in(consumer, &["add", "./sample-pkg"]);
    assert!(
        out.status.success(),
        "panschema add: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let manifest = fs::read_to_string(consumer.join("panschema.toml")).expect("read manifest");
    assert!(
        manifest.contains("sample_schema"),
        "manifest records the publish.toml-declared name: {manifest}"
    );
    assert!(
        !manifest.contains("[generate.sample_schema]"),
        "add declares a dependency and writes no `[generate.<name>]` block: {manifest}"
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !lock_path.exists() && stdout.contains("removed"),
        "a path source carries no pin: the re-run `fetch` removes a leftover lockfile and says so; stdout: {stdout}"
    );
}

/// `--name <alias>` overrides the publish.toml-declared name.
#[test]
fn add_with_name_alias_overrides_inferred_name() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    write_sample_pkg(consumer, "sample-pkg");
    fs::write(consumer.join("panschema.toml"), "[schemas]\n").expect("write manifest");

    let status = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("add")
        .arg("./sample-pkg")
        .arg("--name")
        .arg("my-alias")
        .current_dir(consumer)
        .status()
        .expect("panschema");
    assert!(status.success());

    let manifest = fs::read_to_string(consumer.join("panschema.toml")).expect("read manifest");
    assert!(
        manifest.contains("my-alias"),
        "manifest should use the --name alias: {manifest}"
    );
    assert!(
        !manifest.contains("[schemas.sample_schema]"),
        "alias should override the publish.toml name; got: {manifest}"
    );
}

/// Running `panschema add` for a schema that's already present with the
/// same shape is a no-op (no manifest rewrite, fetch still re-runs).
#[test]
fn add_is_idempotent_for_same_shape() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    write_sample_pkg(consumer, "sample-pkg");
    fs::write(consumer.join("panschema.toml"), "[schemas]\n").expect("write manifest");

    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_panschema"))
            .args(args)
            .current_dir(consumer)
            .status()
            .expect("panschema run")
    };
    assert!(run(&["add", "./sample-pkg"]).success());
    let after_first = fs::read_to_string(consumer.join("panschema.toml")).unwrap();

    assert!(run(&["add", "./sample-pkg"]).success());
    let after_second = fs::read_to_string(consumer.join("panschema.toml")).unwrap();
    assert_eq!(
        after_first, after_second,
        "second add of the same shape must not rewrite the manifest"
    );
}

/// `panschema add github:a/b` (no `@version`) errors at the SchemaSpec
/// parse boundary — before any side effect.
#[test]
fn add_errors_when_github_spec_has_no_version() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    fs::write(consumer.join("panschema.toml"), "[schemas]\n").expect("write manifest");

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("add")
        .arg("github:x/y")
        .current_dir(consumer)
        .output()
        .expect("panschema run");
    assert_eq!(
        output.status.code(),
        COULD_NOT_RUN,
        "add should reject github source without version"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("version"),
        "stderr should explain the missing version: {stderr}"
    );
}

/// Unknown source protocol fails fast.
#[test]
fn add_errors_on_unknown_source_protocol() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    fs::write(consumer.join("panschema.toml"), "[schemas]\n").expect("write manifest");

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("add")
        .arg("gitlab:foo/bar@0.1.0")
        .current_dir(consumer)
        .output()
        .expect("panschema run");
    assert_eq!(
        output.status.code(),
        COULD_NOT_RUN,
        "unknown protocol should fail"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("protocol") || stderr.contains("gitlab"),
        "stderr should call out the unknown protocol: {stderr}"
    );
}

/// `panschema add` against a missing manifest must produce an error
/// message that includes a literal copy-paste shell command to create
/// the manifest. The exact wording matters: the previous "Create one"
/// hint proved too vague for first-time consumers.
#[test]
fn add_missing_manifest_error_includes_literal_init_command() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path();
    // Deliberately *no* panschema.toml here.

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("add")
        .arg("github:foo/bar@1.0.0")
        .current_dir(consumer)
        .output()
        .expect("panschema run");
    assert_eq!(
        output.status.code(),
        COULD_NOT_RUN,
        "add should fail without a manifest"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("echo '[schemas]' > panschema.toml"),
        "stderr should include the copy-paste init command; got: {stderr}"
    );
}

/// `panschema add github:...` against a publish file whose
/// `[files].main` lives in a subdirectory (`schema/<name>.yaml` — the
/// layout `panschema init --from` produces and the producer guide
/// recommends) must succeed.
///
/// Pre-populates the panschema cache with an already-extracted package
/// and points the CLI at it via `PANSCHEMA_CACHE_ROOT`, so the test
/// exercises the post-fetch read-publish-spec path without any network
/// traffic. The regression: `add_schema` previously reached for the
/// publish file via `schema_path.parent()`, which for a subdirectory
/// `main` landed in `schema/` and produced ENOENT on read.
#[test]
fn add_github_source_succeeds_with_subdirectory_main_layout() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let consumer = tmp.path().join("consumer");
    fs::create_dir_all(&consumer).expect("mkdir consumer");
    fs::write(consumer.join("panschema.toml"), "[schemas]\n").expect("write manifest");

    // Pre-populate the cache so the github source short-circuits
    // (no network fetch). Cache layout matches
    // `~/.cache/panschema/github/<owner>/<repo>/<version>/<repo>-<version>/`.
    let cache_root = tmp.path().join("cache");
    let pkg_dir = cache_root
        .join("github")
        .join("test-owner")
        .join("scimantic")
        .join("0.1.0")
        .join("scimantic-0.1.0");
    fs::create_dir_all(pkg_dir.join("schema")).expect("mkdir cached schema/");
    fs::write(
        pkg_dir.join("panschema-publish.toml"),
        publish_toml("scimantic", "0.1.0", "schema/scimantic.yaml"),
    )
    .expect("write cached publish.toml");
    fs::write(
        pkg_dir.join("schema").join("scimantic.yaml"),
        "id: https://example.org/scimantic\nname: scimantic\n",
    )
    .expect("write cached schema");

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("add")
        .arg("github:test-owner/scimantic@0.1.0")
        .current_dir(&consumer)
        .env("PANSCHEMA_CACHE_ROOT", &cache_root)
        .output()
        .expect("panschema run");
    assert!(
        output.status.success(),
        "add should succeed for subdirectory-main layout; \
         stdout: {} \nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );

    let manifest = fs::read_to_string(consumer.join("panschema.toml")).expect("read manifest");
    assert!(
        manifest.contains("scimantic"),
        "manifest should record the schema name from publish.toml: {manifest}"
    );
    assert!(
        manifest.contains("github:test-owner/scimantic"),
        "manifest should record the github source: {manifest}"
    );
}

// ---------------------------------------------------------------------
// Slice 4.5: `panschema init` CLI tests (producer-side scaffolding).
// ---------------------------------------------------------------------

/// `panschema init --name X --version Y --main Z` writes a publish.toml
/// with those exact values.
#[test]
fn init_creates_publish_toml_with_explicit_args() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();

    let status = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("init")
        .arg("--name")
        .arg("my-schema")
        .arg("--version")
        .arg("0.3.1")
        .arg("--main")
        .arg("schema.yaml")
        .current_dir(dir)
        .status()
        .expect("panschema");
    assert!(status.success());

    let body = fs::read_to_string(dir.join("panschema-publish.toml")).expect("read");
    assert!(body.contains(r#"name = "my-schema""#));
    assert!(body.contains(r#"version = "0.3.1""#));
    assert!(body.contains(r#"main = "schema.yaml""#));
}

/// `panschema init --from <linkml.yaml>` extracts name + version from the
/// LinkML file's metadata and pre-fills the publish.toml.
#[test]
fn init_from_existing_linkml_yaml_extracts_name_and_version() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    fs::write(
        dir.join("my-schema.yaml"),
        "id: https://example.org/x\nname: \"derived-name\"\nversion: \"1.4.2\"\n",
    )
    .expect("write linkml");

    let status = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("init")
        .arg("--from")
        .arg("my-schema.yaml")
        .current_dir(dir)
        .status()
        .expect("panschema");
    assert!(status.success(), "init --from should succeed");

    let body = fs::read_to_string(dir.join("panschema-publish.toml")).expect("read");
    assert!(body.contains(r#"name = "derived-name""#));
    assert!(body.contains(r#"version = "1.4.2""#));
    // --from also defaults `main` to the passed file.
    assert!(body.contains(r#"main = "my-schema.yaml""#));
}

/// `panschema init` with no args uses the CWD's basename + safe defaults.
#[test]
fn init_with_no_args_uses_dirname_default() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path().join("widget-schema");
    fs::create_dir_all(&dir).expect("mkdir");

    let status = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("init")
        .current_dir(&dir)
        .status()
        .expect("panschema");
    assert!(status.success());

    let body = fs::read_to_string(dir.join("panschema-publish.toml")).expect("read");
    assert!(
        body.contains(r#"name = "widget-schema""#),
        "default name should be CWD basename; got: {body}"
    );
    assert!(body.contains(r#"version = "0.1.0""#));
    assert!(body.contains(r#"main = "schema.yaml""#));
    assert!(body.contains(r#"linkml = "1.7.0""#));
}

/// Re-running `panschema init` over an existing publish.toml refuses
/// without `--force`.
#[test]
fn init_refuses_clobber_without_force() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    fs::write(dir.join("panschema-publish.toml"), "# placeholder\n").expect("seed");

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("init")
        .arg("--name")
        .arg("anything")
        .current_dir(dir)
        .output()
        .expect("panschema");
    assert_eq!(
        output.status.code(),
        COULD_NOT_RUN,
        "init should refuse to overwrite existing file"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("already exists") && stderr.contains("--force"),
        "stderr should refuse to clobber and name the override: {stderr}"
    );

    // The seed file is intact.
    assert_eq!(
        fs::read_to_string(dir.join("panschema-publish.toml")).unwrap(),
        "# placeholder\n"
    );
}

/// `--force` allows overwriting an existing publish.toml.
#[test]
fn init_force_overwrites_existing() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    fs::write(dir.join("panschema-publish.toml"), "# placeholder\n").expect("seed");

    let status = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("init")
        .arg("--name")
        .arg("real")
        .arg("--version")
        .arg("0.1.0")
        .arg("--main")
        .arg("schema.yaml")
        .arg("--force")
        .current_dir(dir)
        .status()
        .expect("panschema");
    assert!(status.success());

    let body = fs::read_to_string(dir.join("panschema-publish.toml")).expect("read");
    assert!(body.contains(r#"name = "real""#));
    assert!(!body.contains("placeholder"));
}

/// `init` warns when the configured main file doesn't exist yet but still
/// writes the publish.toml (validation is informational).
#[test]
fn init_warns_when_main_file_missing_but_still_writes() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("init")
        .arg("--name")
        .arg("x")
        .arg("--version")
        .arg("0.1.0")
        .arg("--main")
        .arg("does-not-exist.yaml")
        .current_dir(dir)
        .output()
        .expect("panschema");
    assert!(output.status.success(), "init should still succeed");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("warning") && stderr.contains("does-not-exist.yaml"),
        "should print a warning about the missing main file: {stderr}"
    );
    // The two `if`/`else` branches of post-write validation both print
    // a "warning" but with different text: file-missing → "does not
    // exist yet"; reader-parse-failure → wraps the IO/parse error.
    // Asserting on the file-missing-specific phrase pins down WHICH
    // branch fired — so inverting the `!main_full.exists()` predicate
    // is caught even though both branches yield a "warning" stderr.
    assert!(
        stderr.contains("does not exist yet"),
        "should take the file-missing branch, not the parse-error branch: {stderr}"
    );
    assert!(
        dir.join("panschema-publish.toml").exists(),
        "publish.toml should still be written"
    );
}

// ---------------------------------------------------------------------
// Slice 4.6: `panschema release` CLI tests (producer-side version bump).
// ---------------------------------------------------------------------

/// Seed a temp dir with a minimal publish.toml at the given version.
fn seed_publish(dir: &Path, version: &str) {
    fs::write(
        dir.join("panschema-publish.toml"),
        publish_toml("x", version, "schema.yaml"),
    )
    .expect("write publish");
}

/// `release --level patch` bumps the version and prints the suggested
/// git commands; doesn't touch git itself.
#[test]
fn release_bump_only_updates_publish_toml_and_prints_suggestions() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    seed_publish(dir, "0.1.3");

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("release")
        .arg("--level")
        .arg("patch")
        .current_dir(dir)
        .output()
        .expect("panschema");
    assert!(output.status.success(), "release should succeed");

    let body = fs::read_to_string(dir.join("panschema-publish.toml")).unwrap();
    assert!(body.contains(r#"version = "0.1.4""#));

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("0.1.3 → 0.1.4"),
        "stdout should report the bump: {stdout}"
    );
    assert!(
        stdout.contains("git commit -am 'release: v0.1.4'"),
        "stdout should suggest the git commands: {stdout}"
    );
}

/// `--dry-run` prints the plan but doesn't change any files.
#[test]
fn release_dry_run_does_not_modify_files() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    seed_publish(dir, "0.1.0");
    let before = fs::read_to_string(dir.join("panschema-publish.toml")).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("release")
        .arg("--level")
        .arg("minor")
        .arg("--dry-run")
        .current_dir(dir)
        .output()
        .expect("panschema");
    assert!(output.status.success());

    let after = fs::read_to_string(dir.join("panschema-publish.toml")).unwrap();
    assert_eq!(before, after, "dry-run must not modify the file");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Dry run") && stdout.contains("0.1.0 → 0.2.0"));
}

/// `--version <x.y.z>` sets an exact version.
#[test]
fn release_version_arg_sets_exact_version() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    seed_publish(dir, "0.1.0");

    let status = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("release")
        .arg("--version")
        .arg("0.5.0-rc1")
        .current_dir(dir)
        .status()
        .expect("panschema");
    assert!(status.success());

    let body = fs::read_to_string(dir.join("panschema-publish.toml")).unwrap();
    assert!(
        body.contains(r#"version = "0.5.0-rc1""#),
        "version arg should land verbatim: {body}"
    );
}

/// `--level major` from a 0.x.y version goes to 1.0.0 (literal semver,
/// matching cargo-release default).
#[test]
fn release_level_major_from_pre_1_0_goes_to_1_0_0() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    seed_publish(dir, "0.5.7");

    let status = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("release")
        .arg("--level")
        .arg("major")
        .current_dir(dir)
        .status()
        .expect("panschema");
    assert!(status.success());

    let body = fs::read_to_string(dir.join("panschema-publish.toml")).unwrap();
    assert!(body.contains(r#"version = "1.0.0""#));
}

/// `--version` with a non-semver value errors out and doesn't write.
#[test]
fn release_errors_on_invalid_semver_via_version_arg() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    seed_publish(dir, "0.1.0");

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("release")
        .arg("--version")
        .arg("not-a-semver")
        .current_dir(dir)
        .output()
        .expect("panschema");
    assert_eq!(output.status.code(), COULD_NOT_RUN);

    let body = fs::read_to_string(dir.join("panschema-publish.toml")).unwrap();
    assert!(body.contains(r#"version = "0.1.0""#), "file unchanged");
}

/// `release` errors clearly when there's no publish.toml in CWD.
#[test]
fn release_errors_when_publish_toml_missing() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("release")
        .arg("--level")
        .arg("patch")
        .current_dir(tmp.path())
        .output()
        .expect("panschema");
    assert_eq!(output.status.code(), COULD_NOT_RUN);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("panschema-publish.toml") || stderr.contains("panschema init"),
        "stderr should explain the missing file: {stderr}"
    );
}

/// `release` errors when neither `--level` nor `--version` is passed.
#[test]
fn release_errors_when_neither_level_nor_version_given() {
    let tmp = tempfile::tempdir().expect("tempdir");
    seed_publish(tmp.path(), "0.1.0");

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("release")
        .current_dir(tmp.path())
        .output()
        .expect("panschema");
    assert_eq!(output.status.code(), COULD_NOT_RUN);
}

/// `--git` in a clean git repo bumps + commits + tags.
#[test]
fn release_with_git_commits_and_tags() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();

    // Init a git repo + first commit so the working tree is clean.
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "user.name", "Test"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    seed_publish(dir, "0.1.0");
    git(dir, &["add", "."]);
    git(dir, &["commit", "-qm", "initial"]);

    let status = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args(["release", "--level", "patch", "--git"])
        .current_dir(dir)
        .status()
        .expect("panschema");
    assert!(status.success(), "release --git should succeed");

    // Tag should exist.
    let tags = Command::new("git")
        .arg("tag")
        .current_dir(dir)
        .output()
        .unwrap();
    let tag_list = String::from_utf8_lossy(&tags.stdout);
    assert!(
        tag_list.contains("v0.1.1"),
        "expected tag v0.1.1: {tag_list}"
    );

    // Latest commit message should reference the release.
    let log = Command::new("git")
        .args(["log", "-1", "--pretty=%s"])
        .current_dir(dir)
        .output()
        .unwrap();
    let last_msg = String::from_utf8_lossy(&log.stdout);
    assert!(
        last_msg.contains("release: v0.1.1"),
        "expected release commit; got: {last_msg}"
    );
}

/// `--git` refuses when the working tree has uncommitted changes
/// (beyond the bump itself).
#[test]
fn release_with_git_refuses_on_dirty_tree() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();

    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "user.name", "Test"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    seed_publish(dir, "0.1.0");
    // Untracked file = dirty tree.
    fs::write(dir.join("STRAY.txt"), "uncommitted").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args(["release", "--level", "patch", "--git"])
        .current_dir(dir)
        .output()
        .expect("panschema");
    assert_eq!(output.status.code(), COULD_NOT_RUN);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("git working tree is not clean"),
        "stderr should call out the dirty tree: {stderr}"
    );
}

/// `--git` refuses when the target tag already exists.
#[test]
fn release_with_git_refuses_when_tag_already_exists() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();

    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "user.name", "Test"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    seed_publish(dir, "0.1.0");
    git(dir, &["add", "."]);
    git(dir, &["commit", "-qm", "initial"]);
    // Pre-create the tag we're about to try to make.
    git(dir, &["tag", "v0.1.1"]);

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args(["release", "--level", "patch", "--git"])
        .current_dir(dir)
        .output()
        .expect("panschema");
    assert_eq!(output.status.code(), COULD_NOT_RUN);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("already exists"),
        "stderr should call out the existing tag: {stderr}"
    );

    // Critical: panschema's check runs BEFORE the publish.toml bump.
    // git itself would error on `git tag v0.1.1` if the check were
    // bypassed, with the same "already exists" message — but by then
    // publish.toml would already be bumped to 0.1.1 and committed.
    // Asserting the version is still 0.1.0 pins down WHICH layer
    // caught the error.
    let publish = fs::read_to_string(dir.join("panschema-publish.toml")).unwrap();
    assert!(
        publish.contains(r#"version = "0.1.0""#),
        "publish.toml must still be at 0.1.0 — the tag-exists check \
         should reject before the bump:\n{publish}"
    );
}

// ---------------------------------------------------------------------
// Slice 4.7: dogfood-driven fixes to `init` + `release` (2026-05-13).
// ---------------------------------------------------------------------

/// Fix 1: `release --version <V>` when publish.toml is already at V
/// errors out with a clear "nothing to bump" message and doesn't touch
/// any files.
#[test]
fn release_errors_on_noop_bump() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    seed_publish(dir, "0.1.0");
    let before = fs::read_to_string(dir.join("panschema-publish.toml")).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args(["release", "--version", "0.1.0"])
        .current_dir(dir)
        .output()
        .expect("panschema");
    assert_eq!(
        output.status.code(),
        COULD_NOT_RUN,
        "no-op bump should error"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("already") && stderr.contains("0.1.0"),
        "stderr should explain the no-op: {stderr}"
    );
    // File untouched.
    let after = fs::read_to_string(dir.join("panschema-publish.toml")).unwrap();
    assert_eq!(before, after);
}

/// Fix 2: tags created by `release --git` are annotated (the only kind
/// `git push --follow-tags` will push).
#[test]
fn release_with_git_creates_annotated_tag() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();

    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "user.name", "Test"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    seed_publish(dir, "0.1.0");
    git(dir, &["add", "."]);
    git(dir, &["commit", "-qm", "initial"]);

    let status = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args(["release", "--level", "patch", "--git"])
        .current_dir(dir)
        .status()
        .expect("panschema");
    assert!(status.success());

    // An annotated tag has `tag` object-type; a lightweight tag points at
    // a commit directly. `git cat-file -t v0.1.1` returns either "tag" or
    // "commit".
    let kind = Command::new("git")
        .args(["cat-file", "-t", "v0.1.1"])
        .current_dir(dir)
        .output()
        .unwrap();
    let kind_str = String::from_utf8_lossy(&kind.stdout);
    assert_eq!(
        kind_str.trim(),
        "tag",
        "expected an annotated tag (so `git push --follow-tags` works); got: {kind_str}"
    );
}

/// A consumer refuses to name a dataset that leads out of its package, so
/// a release that would ship one is refused before anything is bumped.
#[test]
fn release_refuses_a_dataset_outside_the_package() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    seed_publish(dir, "0.1.0");
    fs::write(
        dir.join("schema.yaml"),
        "id: https://example.org/x\nname: x\n",
    )
    .expect("write linkml");
    let publish = fs::read_to_string(dir.join("panschema-publish.toml")).expect("read");
    fs::write(
        dir.join("panschema-publish.toml"),
        format!("{publish}\n[[instances]]\nname = \"leak\"\ndata = \"../outside.yaml\"\n"),
    )
    .expect("add an instance entry");

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args(["release", "--level", "patch"])
        .current_dir(dir)
        .output()
        .expect("panschema");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        (
            output.status.code(),
            stderr.contains("leak") && stderr.contains("../outside.yaml")
        ),
        (COULD_NOT_RUN, true),
        "the release is refused, naming the entry and its path; got: {stderr}"
    );
    assert!(
        fs::read_to_string(dir.join("panschema-publish.toml"))
            .expect("read")
            .contains("version = \"0.1.0\""),
        "nothing is bumped before the refusal"
    );
}

/// Fix 3: refuse to release while the LinkML main file's `version:`
/// field disagrees with publish.toml.
#[test]
fn release_errors_on_linkml_version_drift() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    // publish.toml says 0.1.0...
    seed_publish(dir, "0.1.0");
    // ...but the LinkML main file says 0.9.0.
    fs::write(
        dir.join("schema.yaml"),
        "id: https://example.org/x\nname: x\nversion: \"0.9.0\"\n",
    )
    .expect("write linkml");

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args(["release", "--level", "patch"])
        .current_dir(dir)
        .output()
        .expect("panschema");
    assert_eq!(
        output.status.code(),
        COULD_NOT_RUN,
        "drift should refuse the release"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("drift") || (stderr.contains("0.1.0") && stderr.contains("0.9.0")),
        "stderr should call out the version disagreement: {stderr}"
    );
}

/// Fix 3 corollary: release proceeds when versions agree.
#[test]
fn release_succeeds_when_linkml_version_matches_publish_toml() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    seed_publish(dir, "0.1.0");
    fs::write(
        dir.join("schema.yaml"),
        "id: https://example.org/x\nname: x\nversion: \"0.1.0\"\n",
    )
    .unwrap();

    let status = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args(["release", "--level", "patch"])
        .current_dir(dir)
        .status()
        .expect("panschema");
    assert!(status.success(), "matching versions should release cleanly");
}

/// Fix 3 corollary: LinkML files without a declared version skip the
/// drift check (no source of truth to compare).
#[test]
fn release_skips_drift_check_when_linkml_has_no_version() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    seed_publish(dir, "0.1.0");
    fs::write(
        dir.join("schema.yaml"),
        "id: https://example.org/x\nname: x\n",
    )
    .unwrap();

    let status = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args(["release", "--level", "patch"])
        .current_dir(dir)
        .status()
        .expect("panschema");
    assert!(status.success(), "no version field → no check → success");
}

/// Fix 4: `panschema init` prints provenance for each field so users
/// can tell what was explicit vs derived from `--from` vs defaulted.
#[test]
fn init_output_shows_field_provenance() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args(["init", "--name", "explicit-name", "--version", "0.2.0"])
        .current_dir(dir)
        .output()
        .expect("panschema");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("name") && stdout.contains("(explicit)"),
        "stdout should label `name` as explicit: {stdout}"
    );
    assert!(
        stdout.contains("version") && stdout.contains("(explicit)"),
        "stdout should label `version` as explicit: {stdout}"
    );
    assert!(
        stdout.contains("main") && stdout.contains("(default)"),
        "stdout should label `main` as default: {stdout}"
    );
    assert!(
        stdout.contains("linkml") && stdout.contains("default"),
        "stdout should label `linkml` as default: {stdout}"
    );
}

/// End-to-end exercise of the `panschema publish` subcommand: builds
/// a synthetic git repo with a tagged release, writes a manifest with
/// a `[publishing]` block, invokes the CLI, and confirms the per-tag
/// and `current/` outputs land where they should.
///
/// This is the integration-level counterpart to the unit tests in
/// `publish.rs::tests` — those exercise the library function;
/// this one exercises the CLI wrapper that's intentionally
/// `#[mutants::skip]`'d in `main.rs`.
#[test]
fn publish_reports_collisions_across_its_declared_instances_entries() {
    // publish already knows the full declared set, so the cross-dataset check
    // runs without being asked.
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo = tmp.path();

    git(repo, &["init", "--initial-branch=main", "--quiet"]);
    git(repo, &["config", "user.email", "test@example.com"]);
    git(repo, &["config", "user.name", "Test"]);
    git(repo, &["config", "commit.gpgsign", "false"]);
    fs::write(
        repo.join("schema.yaml"),
        "id: https://example.org/v0.1.0\n\
         name: publish_collision_fixture\n\
         version: 0.1.0\n\
         prefixes:\n  schema: https://example.org/\n\
         default_prefix: schema\n\
         default_range: string\n\
         classes:\n\
        \x20 Catalog:\n    tree_root: true\n    attributes:\n\
        \x20     things: {range: Thing, multivalued: true, inlined_as_list: true}\n\
        \x20 Thing:\n    attributes:\n      id: {identifier: true}\n",
    )
    .unwrap();
    // Both datasets define `shared` — one individual once loaded together.
    fs::write(repo.join("preview.yaml"), "things:\n  - id: shared\n").unwrap();
    fs::write(
        repo.join("full.yaml"),
        "things:\n  - id: shared\n  - id: extra\n",
    )
    .unwrap();
    fs::write(
        repo.join("panschema-publish.toml"),
        r#"[schema]
name = "publish_collision_fixture"
version = "0.1.0"
linkml = "1.7.0"

[files]
main = "schema.yaml"

[[instances]]
name = "Preview"
data = "preview.yaml"

[[instances]]
name = "Worked example"
data = "full.yaml"
default = true

[publishing]
versions = ["v0.1.0"]
current = "v0.1.0"
output_dir = "site"
"#,
    )
    .unwrap();
    git(repo, &["add", "."]);
    git(repo, &["commit", "-m", "release v0.1.0", "--quiet"]);
    git(repo, &["tag", "v0.1.0"]);

    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("publish")
        .current_dir(repo)
        .output()
        .expect("panschema");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "deliberate overlap does not fail a publish; stderr: {stderr}"
    );
    assert!(
        stderr.contains("minted by more than one dataset")
            && stderr.contains("shared")
            && stderr.contains("preview.yaml")
            && stderr.contains("full.yaml"),
        "publish reports the overlap, naming both declared datasets; got: {stderr}"
    );
}

/// Lay one extracted `contract` package version into a local cache
/// tree, so `github:test-owner/contract` resolves offline via
/// `PANSCHEMA_CACHE_ROOT`. `marker_class` adds a version-identifying
/// class for pin assertions.
fn contract_cache_pkg(cache_root: &Path, version: &str, marker_class: Option<&str>) {
    let pkg = cache_root
        .join("github")
        .join("test-owner")
        .join("contract")
        .join(version)
        .join(format!("contract-{version}"));
    fs::create_dir_all(&pkg).unwrap();
    fs::write(
        pkg.join("panschema-publish.toml"),
        format!(
            "[schema]\nname = \"contract\"\nversion = \"{version}\"\nlinkml = \"1.7.0\"\n\n[files]\nmain = \"contract.yaml\"\n"
        ),
    )
    .unwrap();
    let marker = marker_class
        .map(|m| format!("\x20 {m}:\n    attributes:\n      id: {{identifier: true}}\n"))
        .unwrap_or_default();
    fs::write(
        pkg.join("contract.yaml"),
        format!(
            "id: https://example.org/contract\n\
             name: contract\n\
             version: {version}\n\
             prefixes:\n  contract: https://example.org/contract/\n\
             default_prefix: contract\ndefault_range: string\n\
             classes:\n  Ledger:\n    tree_root: true\n    attributes:\n\
            \x20     records: {{range: Record, multivalued: true, inlined_as_list: true}}\n\
            \x20 Record:\n    attributes:\n      id: {{identifier: true}}\n{marker}"
        ),
    )
    .unwrap();
}

/// Initialize a git repo publishing a trivial own schema plus one
/// `records` dataset against the `contract` dependency, ready to tag.
fn init_contract_consumer(repo: &Path, versions: &str) {
    git(repo, &["init", "--initial-branch=main", "--quiet"]);
    git(repo, &["config", "user.email", "test@example.com"]);
    git(repo, &["config", "user.name", "Test"]);
    git(repo, &["config", "commit.gpgsign", "false"]);
    fs::write(
        repo.join("schema.yaml"),
        "id: https://example.org/own\nname: own_schema\nversion: 0.1.0\n",
    )
    .unwrap();
    fs::write(repo.join("records.yaml"), "records:\n  - id: r1\n").unwrap();
    fs::write(
        repo.join("panschema-publish.toml"),
        format!(
            r#"[schema]
name = "own_schema"
version = "0.1.0"
linkml = "1.7.0"

[files]
main = "schema.yaml"

[[instances]]
name = "records"
data = "records.yaml"
schema = "contract"

[publishing]
versions = [{versions}]
current = "v0.1.0"
output_dir = "site"
"#
        ),
    )
    .unwrap();
    fs::write(
        repo.join("panschema.toml"),
        "[schemas.contract]\nsource = \"github:test-owner/contract\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
}

/// Each published ref renders its dependency page against the
/// dependency version that ref's own manifest pins — resolved from the
/// local cache only, with no network fetch — so a historical page shows
/// the contract as it was.
#[test]
fn publish_renders_each_ref_against_its_pinned_dependency() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let repo = repo.as_path();
    let cache_root = tmp.path().join("cache");
    contract_cache_pkg(&cache_root, "0.1.0", Some("ContractV1"));
    contract_cache_pkg(&cache_root, "0.2.0", Some("ContractV2"));

    init_contract_consumer(repo, "\"v0.1.0\", \"v0.2.0\"");
    git(repo, &["add", "."]);
    git(repo, &["commit", "-m", "release v0.1.0", "--quiet"]);
    git(repo, &["tag", "v0.1.0"]);
    fs::write(
        repo.join("panschema.toml"),
        "[schemas.contract]\nsource = \"github:test-owner/contract\"\nversion = \"0.2.0\"\n",
    )
    .unwrap();
    git(repo, &["add", "."]);
    git(repo, &["commit", "-m", "bump contract to 0.2.0", "--quiet"]);
    git(repo, &["tag", "v0.2.0"]);

    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("publish")
        .current_dir(repo)
        .env("PANSCHEMA_CACHE_ROOT", &cache_root)
        .output()
        .expect("panschema");
    assert!(
        out.status.success(),
        "publish must succeed from a warm cache; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let old_page = fs::read_to_string(repo.join("site/contract/v0.1.0/index.html"))
        .expect("dependency page exists at the ref pinning 0.1.0");
    assert!(
        old_page.contains("ContractV1") && !old_page.contains("ContractV2"),
        "the v0.1.0 page renders the dependency as pinned by that ref's manifest"
    );
    let new_page = fs::read_to_string(repo.join("site/contract/v0.2.0/index.html"))
        .expect("dependency page exists at the ref pinning 0.2.0");
    assert!(
        new_page.contains("ContractV2") && !new_page.contains("ContractV1"),
        "the v0.2.0 page renders the dependency as pinned by that ref's manifest"
    );
}

#[test]
fn publish_refuses_cached_content_that_fails_the_refs_lockfile() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let repo = repo.as_path();
    let cache_root = tmp.path().join("cache");
    contract_cache_pkg(&cache_root, "0.1.0", None);
    let good = panschema::lockfile::checksum_file(
        &cache_root
            .join("github/test-owner/contract/0.1.0/contract-0.1.0")
            .join("contract.yaml"),
    )
    .unwrap();

    init_contract_consumer(repo, "\"v0.1.0\", \"v0.2.0\", \"v0.3.0\", \"v0.4.0\"");
    let lock = |version: &str, checksum: &str| {
        format!(
            "[[schema]]\nname = \"contract\"\nversion = \"{version}\"\nsource = \"github:test-owner/contract\"\nchecksum = \"{checksum}\"\n"
        )
    };
    fs::write(repo.join("panschema.lock"), lock("0.1.0", &good)).unwrap();
    git(repo, &["add", "."]);
    git(repo, &["commit", "-m", "release v0.1.0", "--quiet"]);
    git(repo, &["tag", "v0.1.0"]);
    fs::write(
        repo.join("panschema.lock"),
        lock(
            "0.1.0",
            "sha256:1111111111111111111111111111111111111111111111111111111111111111",
        ),
    )
    .unwrap();
    git(repo, &["add", "."]);
    git(repo, &["commit", "-m", "drift the lockfile", "--quiet"]);
    git(repo, &["tag", "v0.2.0"]);
    fs::write(repo.join("panschema.lock"), "not = valid = toml").unwrap();
    git(repo, &["add", "."]);
    git(repo, &["commit", "-m", "break the lockfile", "--quiet"]);
    git(repo, &["tag", "v0.3.0"]);
    fs::write(repo.join("panschema.lock"), lock("0.9.9", &good)).unwrap();
    git(repo, &["add", "."]);
    git(
        repo,
        &["commit", "-m", "stale the lockfile version", "--quiet"],
    );
    git(repo, &["tag", "v0.4.0"]);

    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("publish")
        .current_dir(repo)
        .env("PANSCHEMA_CACHE_ROOT", &cache_root)
        .output()
        .expect("panschema");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "a drifted ref skips its page, never fails the publish; stderr: {stderr}"
    );
    assert!(
        repo.join("site/contract/v0.1.0/index.html").exists(),
        "the ref whose lockfile matches renders its dependency page"
    );
    assert!(
        !repo.join("site/contract/v0.2.0").exists(),
        "the ref whose lockfile disagrees with the cache gets no dependency page"
    );
    assert!(
        stderr.contains("checksum") && stderr.contains("v0.2.0"),
        "the skip note names the checksum mismatch at the drifted ref; got: {stderr}"
    );
    assert!(
        !repo.join("site/contract/v0.3.0").exists()
            && stderr.contains("panschema.lock does not parse"),
        "a committed lockfile that fails to parse refuses the page instead of silently \
         disabling the gate; got: {stderr}"
    );
    assert!(
        !repo.join("site/contract/v0.4.0").exists()
            && stderr.contains("lockfile records version 0.9.9")
            && stderr.contains("stale"),
        "a lock disagreeing with its own ref's manifest is called stale, not blamed on \
         the cache; got: {stderr}"
    );
}

/// A cold cache does not fail the publish, but the skip note carries
/// the resolver's own message — naming `panschema fetch` as the fix —
/// rather than reading like the dependency was never declared.
#[test]
fn publish_with_a_cold_cache_names_the_fetch_fix() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let repo = repo.as_path();
    let cache_root = tmp.path().join("empty-cache");

    init_contract_consumer(repo, "\"v0.1.0\"");
    git(repo, &["add", "."]);
    git(repo, &["commit", "-m", "release v0.1.0", "--quiet"]);
    git(repo, &["tag", "v0.1.0"]);

    let out = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("publish")
        .current_dir(repo)
        .env("PANSCHEMA_CACHE_ROOT", &cache_root)
        .output()
        .expect("panschema");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "a cold cache skips the page, never fails the publish; stderr: {stderr}"
    );
    assert!(
        repo.join("site/v0.1.0/index.html").exists(),
        "the own page still publishes"
    );
    assert!(
        !repo.join("site/contract").exists(),
        "no dependency page can build from a cold cache"
    );
    assert!(
        stderr.contains("panschema fetch"),
        "the skip note names the fix; got: {stderr}"
    );
}

#[test]
fn cli_publish_builds_per_version_subdirs_and_current_alias() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo = tmp.path();

    // Init a synthetic repo with one tagged release. Deterministic
    // identity so commits hash stably across CI runners and the local
    // dev box.
    git(repo, &["init", "--initial-branch=main", "--quiet"]);
    git(repo, &["config", "user.email", "test@example.com"]);
    git(repo, &["config", "user.name", "Test"]);
    git(repo, &["config", "commit.gpgsign", "false"]);
    fs::write(
        repo.join("schema.yaml"),
        "id: https://example.org/v0.1.0\n\
         name: cli_publish_fixture\n\
         version: 0.1.0\n\
         prefixes:\n  schema: https://example.org/\n\
         default_prefix: schema\n\
         classes:\n  Thing:\n    description: a thing\n",
    )
    .unwrap();
    git(repo, &["add", "schema.yaml"]);
    git(repo, &["commit", "-m", "release v0.1.0", "--quiet"]);
    git(repo, &["tag", "v0.1.0"]);

    // Manifest with [publishing] that lists neither `versions` nor
    // `current`: the tag is read from the repository and, as its only
    // release, stands as current.
    fs::write(
        repo.join("panschema-publish.toml"),
        r#"[schema]
name = "cli_publish_fixture"
version = "0.1.0"
linkml = "1.7.0"

[files]
main = "schema.yaml"

[publishing]
output_dir = "site"
"#,
    )
    .unwrap();

    let status = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("publish")
        .current_dir(repo)
        .status()
        .expect("panschema");
    assert!(status.success(), "panschema publish exited with error");

    // Per-tag output exists.
    assert!(
        repo.join("site/v0.1.0/index.html").is_file(),
        "expected site/v0.1.0/index.html to exist"
    );
    // current/ alias is a byte-equal copy of the v0.1.0 output.
    let v01 = fs::read(repo.join("site/v0.1.0/index.html")).unwrap();
    let current = fs::read(repo.join("site/current/index.html")).unwrap();
    assert_eq!(
        current, v01,
        "current/index.html must be byte-equal to v0.1.0/index.html"
    );

    // Rendered output carries the version-cohort UX: the dropdown
    // names every cohort member, defaults to this page's version,
    // and the `current` page does NOT show the stale banner.
    let v01_html = String::from_utf8(v01).unwrap();
    assert!(
        v01_html.contains(r#"id="version-select""#),
        "rendered v0.1.0/index.html must include the version-select dropdown"
    );
    assert!(
        v01_html.contains(r#"value="v0.1.0" selected"#),
        "v0.1.0 dropdown must default-select its own version"
    );
    assert!(
        !v01_html.contains(r#"<div class="version-banner version-banner-stale""#),
        "v0.1.0 is the `current` version here; stale banner must not render"
    );
}

/// CLI exit-code contract: `panschema publish` against a manifest
/// without a `[publishing]` section fails fast and the error message
/// names the missing section.
#[test]
fn cli_publish_errors_when_publishing_section_absent() {
    let tmp = tempfile::tempdir().expect("tempdir");
    fs::write(
        tmp.path().join("panschema-publish.toml"),
        publish_toml("x", "0.1.0", "schema.yaml"),
    )
    .unwrap();
    fs::write(tmp.path().join("schema.yaml"), "id: x\nname: x\n").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .arg("publish")
        .current_dir(tmp.path())
        .output()
        .expect("panschema");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        COULD_NOT_RUN,
        "a publish file without [publishing] cannot run; stderr:\n{stderr}"
    );
    assert!(
        stderr.contains("[publishing]"),
        "stderr should name the missing [publishing] section: {stderr}"
    );
}

/// Fix 4 corollary: `--from` provenance is labeled distinctly.
#[test]
fn init_output_shows_from_provenance_when_from_used() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path();
    fs::write(
        dir.join("schema.yaml"),
        "id: https://example.org/x\nname: from-name\nversion: \"3.1.4\"\n",
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_panschema"))
        .args(["init", "--from", "schema.yaml"])
        .current_dir(dir)
        .output()
        .expect("panschema");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("from-name") && stdout.contains("from --from"),
        "stdout should label name as `from --from`: {stdout}"
    );
    assert!(
        stdout.contains("3.1.4") && stdout.contains("from --from"),
        "stdout should label version as `from --from`: {stdout}"
    );
}

/// `panschema generate` on a root schema that `imports:` a local file
/// merges the import in before any writer runs: the generated HTML
/// renders a class card for a class defined only in the imported file,
/// alongside the root's own class.
#[test]
fn generate_merges_single_import() {
    let site = generate_site(
        "../panschema-model/tests/fixtures/imports/app.yaml",
        &["--format", "html", "--no-graph", "--offline"],
    );
    let out_dir = site.path();

    let html = fs::read_to_string(out_dir.join("index.html")).expect("read index.html");
    assert!(
        html.contains(r##"id="class-Address""##),
        "class defined only in the import should render a card in the merged HTML"
    );
    assert!(
        html.contains(r##"id="class-Customer""##),
        "the root's own class should still render"
    );
}

/// `mdbook-panschema editions --authoring` prints the authoring edition's
/// book directory and nothing else, so a script can take its output as a
/// path. Every command of the binary exits 2 when it cannot run.
#[test]
fn mdbook_panschema_prints_the_authoring_book_and_exits_2_when_it_cannot_run() {
    let dir = tempfile::tempdir().expect("tempdir");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_mdbook-panschema"))
            .args(args)
            .arg(dir.path())
            .output()
            .expect("run mdbook-panschema")
    };

    for args in [
        &["install"][..],
        &["editions"][..],
        &["editions", "--authoring"][..],
        &["editions", "--edge-from-worktree"][..],
    ] {
        let out = run(args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            COULD_NOT_RUN,
            "{args:?}; stderr:\n{stderr}"
        );
        assert!(
            stderr.contains("panschema-publish.toml") && !stderr.contains("Usage:"),
            "{args:?} should fail for want of a publish spec, not on its arguments; \
             stderr:\n{stderr}"
        );
        assert!(out.stdout.is_empty(), "{args:?}: an error prints no path");
    }

    let book = dir.path().join("book").join("editions").join("2");
    fs::create_dir_all(&book).expect("book dir");
    fs::write(book.join("book.toml"), "[book]\n").expect("book.toml");
    fs::write(
        dir.path().join("panschema-publish.toml"),
        publish_toml("x", "0.1.0", "schema.yaml")
            + "[publishing]\nedge = \"main\"\noutput_dir = \"site/schema\"\n\
               [editions]\noutput_dir = \"site\"\n\
               [[editions.edition]]\nid = \"1\"\nbook = \"book/editions/1\"\nfrom = \"v0.1.0\"\n\
               [[editions.edition]]\nid = \"2\"\nbook = \"book/editions/2\"\nfrom = \"v0.3.0\"\n",
    )
    .expect("spec");
    let out = run(&["editions", "--authoring"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8(out.stdout).expect("utf-8 path"),
        format!("{}\n", book.display()),
        "stdout is the path alone, in the platform's spelling"
    );

    let out = run(&["editions", "--authoring", "--edge-from-worktree"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), COULD_NOT_RUN, "stderr:\n{stderr}");
    assert!(
        stderr.contains("--edge-from-worktree") && stderr.contains("Usage:"),
        "--authoring builds nothing, so the flags are refused together; stderr:\n{stderr}"
    );
}

/// A consumer of the depot schema whose manifest ends with `generate`.
fn depot_consumer(schema: &str, generate: &str) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().expect("tempdir");
    write_pkg(
        &tmp.path().join("depot"),
        "depot",
        "0.1.0",
        "depot.yaml",
        schema,
    );
    fs::write(
        tmp.path().join("panschema.toml"),
        format!("[schemas]\ndepot = {{ path = \"depot\" }}\n\n{generate}"),
    )
    .expect("write manifest");
    tmp
}

const DEPOT_SERVICE: &str = include_str!("../fixtures/depot_service.yaml");

/// The path templates of the OpenAPI document at `openapi.json`.
fn openapi_paths(consumer: &Path) -> Vec<String> {
    let text = fs::read_to_string(consumer.join("openapi.json")).expect("read the document");
    let doc: serde_json::Value = serde_json::from_str(&text).expect("the document is JSON");
    doc.get("paths")
        .and_then(|paths| paths.as_object())
        .map(|paths| paths.keys().cloned().collect())
        .unwrap_or_default()
}

#[test]
fn an_operations_section_adds_the_paths_of_what_a_root_holds_and_check_covers_them() {
    let with_unnamed_records = DEPOT_SERVICE.replace(
        "      carriers:",
        "      remarks: {range: Note, multivalued: true, inlined_as_list: true}\n      carriers:",
    );
    let tmp = depot_consumer(
        &with_unnamed_records,
        "[generate.depot]\nopenapi = \"openapi.json\"\n\n\
         [generate.depot.operations.roots.Depot]\nprefix = \"/v2\"\n",
    );
    let consumer = tmp.path();

    let out = run_in(consumer, &["generate"]);
    assert!(out.status.success(), "stderr: {}", stderr_of(&out));
    assert_eq!(
        openapi_paths(consumer),
        [
            "/v2/carriers",
            "/v2/carriers/{id}",
            "/v2/products",
            "/v2/products/{id}",
            "/v2/shipments",
            "/v2/shipments/{id}",
        ]
    );
    let stderr = stderr_of(&out);
    for slot in ["`remarks`", "`parcels`"] {
        assert!(
            stderr
                .lines()
                .any(|line| line.starts_with("warning:") && line.contains(slot)),
            "{slot}, whose records get no paths, is named; stderr: {stderr}"
        );
    }
    assert_eq!(
        run_in(consumer, &["generate", "--check"]).status.code(),
        Some(0),
        "a fresh document has not drifted"
    );

    let document = consumer.join("openapi.json");
    let mut edited = fs::read(&document).expect("read the document");
    edited.push(b'\n');
    fs::write(&document, edited).expect("edit the document");
    let out = run_in(consumer, &["generate", "--check"]);
    let stderr = stderr_of(&out);
    assert_eq!(
        (out.status.code(), stderr.contains("openapi.json")),
        (FOUND, true),
        "(exit code, names the document) for one changed byte; stderr: {stderr}"
    );
}

#[test]
fn without_an_operations_section_the_openapi_document_has_no_paths() {
    let tmp = depot_consumer(
        DEPOT_SERVICE,
        "[generate.depot]\nopenapi = \"openapi.json\"\n",
    );

    let out = run_in(tmp.path(), &["generate"]);

    assert!(out.status.success(), "stderr: {}", stderr_of(&out));
    assert_eq!(openapi_paths(tmp.path()), Vec::<String>::new());
}

/// Each defect stops the entry before any of its outputs is written, though
/// the Rust module is written ahead of the document.
#[test]
fn a_document_that_cannot_be_written_stops_the_entry_before_any_output() {
    let clash = DEPOT_SERVICE.replace(
        "  Note:\n",
        "  ShipmentInput:\n    attributes:\n      text: {}\n  Note:\n",
    );
    let unknown = DEPOT_SERVICE.replace("server_assigned: revision", "server_assigned: version");
    for (schema, root, named) in [
        (clash.as_str(), "Depot", "class `ShipmentInput`"),
        (unknown.as_str(), "Depot", "slot `revision`"),
        (DEPOT_SERVICE, "Warehouse", "names `Warehouse`"),
    ] {
        let tmp = depot_consumer(
            schema,
            &format!(
                "[generate.depot]\nrust = \"depot.rs\"\nopenapi = \"openapi.json\"\n\n\
                 [generate.depot.operations.roots.{root}]\nprefix = \"/v2\"\n"
            ),
        );

        let out = run_in(tmp.path(), &["generate"]);

        let stderr = stderr_of(&out);
        let error = stderr
            .lines()
            .skip_while(|line| !line.starts_with("Error"))
            .collect::<String>();
        assert_eq!(
            (
                out.status.code(),
                error.contains(named),
                tmp.path().join("depot.rs").exists(),
                tmp.path().join("openapi.json").exists(),
            ),
            (COULD_NOT_RUN, true, false, false),
            "(exit code, the error says {named}, Rust written, document written); \
             stderr: {stderr}"
        );
    }
}
