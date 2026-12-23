pub trait Class {
    const IRI: &'static str;
}

pub trait Property {
    type Domain: Class;
    type Range: Class;
    const IRI: &'static str;
}

pub trait Aligned<Other: Property> {}

pub const B00T_NS: &str = "http://b00t.promptexecution.com/ontology#";

macro_rules! ontology {
    (pub mod $m:ident = $ns:literal {
        $( class $c:ident = $cl:literal; )*
        $( prop $p:ident : $d:ident -> $r:ident = $pl:literal; )*
    }) => {
        pub mod $m {
            use super::{Class, Property};
            pub const NS: &str = $ns;
            $( pub struct $c; impl Class for $c { const IRI: &'static str = concat!($ns, $cl); } )*
            $( pub struct $p; impl Property for $p { type Domain = $d; type Range = $r; const IRI: &'static str = concat!($ns, $pl); } )*
        }
    };
}

macro_rules! alignments {
    ( $( $a:path = $b:path; )* ) => {
        $( impl Aligned<$b> for $a {} impl Aligned<$a> for $b {} )*
        pub fn declared_alignments() -> &'static [(&'static str, &'static str)] {
            const A: &[(&str, &str)] = &[ $( (<$a as Property>::IRI, <$b as Property>::IRI) ),* ];
            A
        }
    };
}

ontology! {
    pub mod req = "urn:kr0ki:req#" {
        class Requirement = "Requirement";
        class Element = "Element";
        class Text = "Text";
        prop Id: Requirement -> Text = "id";
        prop DerivedFrom: Requirement -> Requirement = "derivedFrom";
        prop DependsOn: Requirement -> Requirement = "dependsOn";
        prop SatisfiedBy: Requirement -> Element = "satisfiedBy";
        prop VerifiedBy: Requirement -> Element = "verifiedBy";
        prop AllocatedTo: Requirement -> Element = "allocatedTo";
    }
}

ontology! {
    pub mod b00t = "http://b00t.promptexecution.com/ontology#" {
        class Datum = "Datum";
        prop DependsOn: Datum -> Datum = "dependsOn";
    }
}

alignments! { b00t::DependsOn = req::DependsOn; }

pub fn alignment_turtle() -> String {
    let mut lines = Vec::new();
    for (a, b) in declared_alignments() {
        lines.push(format!(
            "<{}> <http://www.w3.org/2002/07/owl#equivalentProperty> <{}> .",
            a, b
        ));
    }
    lines.sort();
    lines.join("\n") + "\n"
}
