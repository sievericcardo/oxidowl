mod helpers;
use oxidowl::ontology::{Axiom, Ontology};
#[test]
fn dump_fixtures() {
    for n in [
        "608", "615", "641", "643", "644", "646", "650", "617", "626", "630", "606", "628", "631",
    ] {
        let p = format!("/tmp/w3c/WebOnt-description-logic-{n}.rdf");
        let Ok(onto) = Ontology::from_file(&p, None) else {
            println!("== {n}: PARSE FAIL");
            continue;
        };
        println!("== {n} ==");
        for a in onto.axioms() {
            if matches!(a, Axiom::Declaration(_)) {
                continue;
            }
            let s = format!("{a:?}");
            println!("  {}", &s[..s.len().min(300)]);
        }
    }
}
