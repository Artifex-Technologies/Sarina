//! Go: `go/skills/tool.go`: the `skill` tool (only model_invocable skills listed or runnable; a skill's allowed_tools in
//! the metadata, which the agent uses only to narrow its registry), and `skill_section` and `skill_search` for long
//! skills (testdata/parity/skills.json).
//!
//! Not Go's: a skill's `needs` (the tools it is pointless without). [`skill_tool_for`] and [`library_tools_for`] take the
//! session's registered tools and leave out a skill that needs one the session does not have: it is not listed, not run
//! for the model, and its sections are not read or searched for the model. Without that set ([`skill_tool`],
//! [`library_tools`]) every model_invocable skill is listed, as in Go.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use super::discover::Catalog;
use super::parse::Skill;
use super::recall::Library;
use crate::goany::Any;
use crate::gotext;
use crate::llm::types::ToolSpec;
use crate::tools::files::fail;
use crate::tools::registry::{Class, Output, Permission, Tool};

pub const TOOL_NAME: &str = "skill";
pub const SECTION_TOOL_NAME: &str = "skill_section";
pub const SEARCH_TOOL_NAME: &str = "skill_search";

fn obj(pairs: &[(&str, Any)]) -> Any {
    Any::Object(pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect())
}

fn s(v: &str) -> Any {
    Any::String(v.to_owned())
}

fn str_prop(desc: &str, min: bool) -> Any {
    let mut p = vec![("type", s("string")), ("description", s(desc))];
    if min {
        p.push(("minLength", Any::Number(1.0)));
    }
    obj(&p)
}

fn params(props: &[(&str, Any)], required: &[&str]) -> BTreeMap<String, Any> {
    BTreeMap::from([
        ("type".to_owned(), s("object")),
        ("properties".to_owned(), obj(props)),
        ("required".to_owned(), Any::Array(required.iter().map(|r| s(r)).collect())),
    ])
}

fn arg(args: &BTreeMap<String, Any>, k: &str) -> String {
    match args.get(k) {
        Some(Any::String(v)) => v.clone(),
        _ => String::new(),
    }
}

/// Go's `Tool`: the skill tool, or None when no skill is model_invocable (then it is not offered).
pub fn skill_tool(cat: Arc<Catalog>, lib: Option<Arc<Library>>) -> Option<Tool> {
    skill_tool_for(cat, lib, None)
}

/// Whether the model is shown a skill: it may invoke it, and every tool the skill names as needed (`needs`) is among the
/// session's `registered` ones. None: no session to ask, every model_invocable skill (Go's behaviour).
fn shown(sk: &Skill, registered: Option<&HashSet<String>>) -> bool {
    sk.model_invocable && registered.is_none_or(|have| sk.needs.iter().all(|t| have.contains(t)))
}

/// The skill tool for a session whose registered tools are `registered` (their names before permissions and plan mode
/// hide any, so a skill does not come and go with those): a skill that needs a tool the session does not have is neither
/// listed nor run for the model. The operator's `/skill` and `skill run` do not come through here.
pub fn skill_tool_for(cat: Arc<Catalog>, lib: Option<Arc<Library>>, registered: Option<&HashSet<String>>) -> Option<Tool> {
    let list: Vec<String> = cat.skills.iter().filter(|sk| shown(sk, registered)).map(|s| s.name.clone()).collect();
    if list.is_empty() {
        return None;
    }
    let mut b =
        String::from("Run a named, reusable procedure. The result is the procedure's instructions; follow them. Available skills:\n");
    for sk in cat.skills.iter().filter(|sk| shown(sk, registered)) {
        b.push_str(&format!("- {}: {}", sk.name, sk.description));
        if !sk.when_to_use.is_empty() {
            b.push_str(&format!(" (use when: {})", sk.when_to_use));
        }
        b.push('\n');
    }
    let spec = ToolSpec {
        name: TOOL_NAME.into(),
        description: b.trim_end_matches('\n').to_owned(),
        parameters: Some(params(
            &[
                ("name", str_prop("The skill's name.", true)),
                ("arguments", str_prop("Text substituted for $ARGUMENTS in the skill.", false)),
            ],
            &["name"],
        )),
    };
    let handler = move |args: &BTreeMap<String, Any>, _: &crate::tools::registry::Context| -> Output {
        let (name, arguments) = (arg(args, "name"), arg(args, "arguments"));
        let Some(sk) = cat.get(&name).filter(|sk| list.contains(&sk.name)) else {
            return fail(format!("no skill named {} is available to you; available: {}", gotext::quote(&name), list.join(", ")));
        };
        let mut md = BTreeMap::from([("skill".to_owned(), s(&sk.name))]);
        if sk.has_allowed {
            md.insert("skill_allowed_tools".into(), Any::Array(sk.allowed_tools.iter().map(|t| s(t)).collect()));
        }
        Output { content: sk.expand_with(&arguments, lib.as_deref()), metadata: md, error: None }
    };
    Some(Tool {
        spec,
        handler: Arc::new(handler),
        requires: Permission::None,
        class: Class::ReadOnly,
        stream: None,
        refuses: None,
        set: "skills".into(),
    })
}

/// Go's `LibraryTools`: skill_section and skill_search, offered when any skill is long (none otherwise).
pub fn library_tools(cat: Arc<Catalog>, lib: Arc<Library>) -> Vec<Tool> {
    library_tools_for(cat, lib, None)
}

/// The two tools for a session whose registered tools are `registered`: the long skills they name, read and search are
/// the ones the skill tool lists ([`skill_tool_for`]). A skill left out for what it needs is hidden in `lib`
/// ([`Library::hide`]), so neither tool gives the model its text (naming it or not) and a search makes no index of it;
/// the operator running it (`/skill`, `skill run`) opens it for that session, as for a skill the model may not invoke.
pub fn library_tools_for(cat: Arc<Catalog>, lib: Arc<Library>, registered: Option<&HashSet<String>>) -> Vec<Tool> {
    if !cat.skills.iter().any(|sk| sk.is_library()) {
        return Vec::new();
    }
    for sk in cat.skills.iter().filter(|sk| sk.model_invocable && !shown(sk, registered)) {
        lib.hide(&sk.name);
    }
    let long: Vec<String> = cat.skills.iter().filter(|sk| sk.is_library() && shown(sk, registered)).map(|sk| sk.name.clone()).collect();
    let names = if long.is_empty() { "(only one the operator has started)".to_owned() } else { long.join(", ") };
    let (c1, l1, n1) = (cat.clone(), lib.clone(), names.clone());
    let section = Tool {
        spec: ToolSpec {
            name: SECTION_TOOL_NAME.into(),
            description: format!("Read one section of a long skill (its table of contents is in the skill's text). Long skills: {names}"),
            parameters: Some(params(
                &[
                    ("skill", str_prop("The skill's name.", true)),
                    ("section", str_prop("The section's number from the table of contents, or (part of) its title.", true)),
                ],
                &["skill", "section"],
            )),
        },
        handler: Arc::new(move |args, _| {
            let (name, which) = (arg(args, "skill"), arg(args, "section"));
            let Some(sk) = c1.get(&name).filter(|sk| sk.is_library() && l1.readable(sk)) else {
                return fail(format!("no long skill named {} that you may read; long skills: {n1}", gotext::quote(&name)));
            };
            let Some((n, sec)) = sk.section(&which) else {
                return fail(format!(
                    "skill {} has no section {} (it has {}; use a number from its table of contents, or skill_search)",
                    sk.name,
                    gotext::quote(&which),
                    sk.sections.len()
                ));
            };
            let next =
                if n < sk.sections.len() { format!("\n\n(next: section {}, {})", n + 1, sk.sections[n].title) } else { String::new() };
            Output {
                content: format!("{}, section {n} of {}: {}\n\n{}{next}", sk.name, sk.sections.len(), sec.title, sec.text),
                metadata: BTreeMap::from([("skill".to_owned(), s(&sk.name)), ("section".to_owned(), Any::Int(n as i64))]),
                error: None,
            }
        }),
        requires: Permission::None,
        class: Class::ReadOnly,
        stream: None,
        refuses: None,
        set: "skills".into(),
    };
    let search = Tool {
        spec: ToolSpec {
            name: SEARCH_TOOL_NAME.into(),
            description: format!(
                "Find the passages of long skills that are about something (by meaning when the embedding model is there, else by \
                 words). Long skills: {names}"
            ),
            parameters: Some(params(
                &[
                    ("query", str_prop("What to find, in words.", true)),
                    ("skill", str_prop("Only this skill (optional; all long skills without it).", false)),
                    ("limit", obj(&[("type", s("integer")), ("description", s("How many passages (default 5, at most 10)."))])),
                ],
                &["query"],
            )),
        },
        handler: Arc::new(move |args, _| {
            let (query, skill) = (arg(args, "query"), arg(args, "skill"));
            let mut limit = 5;
            if let Some(Any::Number(f)) = args.get("limit") {
                if *f >= 1.0 {
                    limit = (*f as i64).min(10) as usize;
                }
            }
            let (found, how) = match lib.search(&skill, &query, limit) {
                Ok(r) => r,
                Err(e) => return fail(e),
            };
            if found.is_empty() {
                return Output {
                    content: format!(
                        "Nothing in the long skills matches that ({how}). Try other words, or open a section from a table of contents."
                    ),
                    ..Output::default()
                };
            }
            let mut b = format!("{} passage(s), found {how}:\n", found.len());
            for p in &found {
                b.push_str(&format!("\n--- {}, section {}: {} ---\n{}\n", p.skill, p.section, p.title, p.text));
            }
            Output { content: b, metadata: BTreeMap::from([("found".to_owned(), Any::Int(found.len() as i64))]), error: None }
        }),
        requires: Permission::None,
        class: Class::ReadOnly,
        stream: None,
        refuses: None,
        set: "skills".into(),
    };
    vec![section, search]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::library::Section;

    fn skill(name: &str, needs: &[&str], invocable: bool, long: bool) -> Skill {
        Skill {
            name: name.into(),
            description: format!("About {name}."),
            needs: needs.iter().map(|n| n.to_string()).collect(),
            model_invocable: invocable,
            user_invocable: true,
            body: format!("Do {name}: $ARGUMENTS"),
            sections: if long { vec![Section { title: "One".into(), text: "Text.".into() }] } else { Vec::new() },
            ..Skill::default()
        }
    }

    fn catalog() -> Arc<Catalog> {
        Arc::new(Catalog {
            skills: vec![
                skill("plain", &[], true, false),
                skill("crypto", &["crypto_identify"], true, true),
                skill("both", &["read_file", "quantum_sim"], true, false),
                skill("operators", &["read_file"], false, true),
                skill("fix", &["system_status"], true, true),
            ],
            ..Catalog::default()
        })
    }

    fn have(names: &[&str]) -> HashSet<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    /// The names the skill tool lists.
    fn listed(registered: Option<&HashSet<String>>) -> Vec<String> {
        let Some(t) = skill_tool_for(catalog(), None, registered) else { return Vec::new() };
        t.spec.description.lines().filter_map(|l| l.strip_prefix("- ")?.split_once(": ").map(|(n, _)| n.to_owned())).collect()
    }

    fn call(t: &Tool, name: &str) -> Output {
        (t.handler)(&BTreeMap::from([("name".to_owned(), s(name))]), &crate::tools::registry::Context::default())
    }

    #[test]
    fn a_skill_is_listed_when_every_tool_it_needs_is_registered() {
        // no session to ask: every model_invocable skill, as Go lists them (and as skill_tool does)
        assert_eq!(listed(None), ["plain", "crypto", "both", "fix"]);
        let go = skill_tool(catalog(), None).unwrap().spec.description;
        assert_eq!(go, skill_tool_for(catalog(), None, None).unwrap().spec.description);
        // a session: the key absent, or all of its names registered
        assert_eq!(listed(Some(&have(&[]))), ["plain"]);
        assert_eq!(listed(Some(&have(&["read_file", "bash"]))), ["plain"]);
        assert_eq!(listed(Some(&have(&["crypto_identify"]))), ["plain", "crypto"]);
        assert_eq!(listed(Some(&have(&["read_file", "quantum_sim", "system_status"]))), ["plain", "both", "fix"]);
        // names are whole and exact
        assert_eq!(listed(Some(&have(&["crypto_identify_more", "Crypto_Identify", "crypto"]))), ["plain"]);
        // never one the model may not invoke, whatever is registered
        assert!(!listed(Some(&have(&["read_file", "crypto_identify", "quantum_sim", "system_status"]))).contains(&"operators".to_owned()));
    }

    #[test]
    fn no_tool_when_nothing_is_left_to_list() {
        let only = Arc::new(Catalog { skills: vec![skill("crypto", &["crypto_identify"], true, false)], ..Catalog::default() });
        assert!(skill_tool_for(only.clone(), None, Some(&have(&["read_file"]))).is_none());
        assert!(skill_tool_for(only.clone(), None, Some(&have(&["crypto_identify"]))).is_some());
        assert!(skill_tool(only, None).is_some());
    }

    #[test]
    fn a_skill_that_is_not_listed_is_not_run_for_the_model() {
        let t = skill_tool_for(catalog(), None, Some(&have(&["crypto_identify"]))).unwrap();
        assert_eq!(call(&t, "crypto").content, "Do crypto: ");
        assert_eq!(call(&t, "CRYPTO").content, "Do crypto: ");
        for hidden in ["both", "fix", "operators", "nothing"] {
            let out = call(&t, hidden);
            let Some(crate::tools::registry::ToolError::Failed(why)) = out.error else { panic!("{hidden} ran") };
            assert_eq!(why, format!("no skill named {} is available to you; available: plain, crypto", gotext::quote(hidden)));
        }
        // without a session's set a skill that needs something runs, as in Go
        assert_eq!(call(&skill_tool(catalog(), None).unwrap(), "both").content, "Do both: ");
    }

    #[test]
    fn the_long_skills_named_are_the_listed_ones() {
        let lib = |cat: &Arc<Catalog>| Arc::new(Library::new(cat.clone(), None, ""));
        let long = |registered: Option<&HashSet<String>>| {
            let cat = catalog();
            let tools = library_tools_for(cat.clone(), lib(&cat), registered);
            assert_eq!(tools.iter().map(|t| t.spec.name.as_str()).collect::<Vec<_>>(), [SECTION_TOOL_NAME, SEARCH_TOOL_NAME]);
            let d = tools[0].spec.description.clone();
            assert!(tools[1].spec.description.ends_with(d.rsplit_once("Long skills: ").unwrap().1));
            d.rsplit_once("Long skills: ").unwrap().1.to_owned()
        };
        assert_eq!(long(None), "crypto, fix");
        let cat = catalog();
        assert_eq!(
            library_tools(cat.clone(), lib(&cat))[0].spec.description,
            library_tools_for(cat.clone(), lib(&cat), None)[0].spec.description
        );
        assert_eq!(long(Some(&have(&["system_status"]))), "fix");
        assert_eq!(long(Some(&have(&["crypto_identify", "system_status"]))), "crypto, fix");
        assert_eq!(long(Some(&have(&["read_file"]))), "(only one the operator has started)");
    }

    #[test]
    fn a_long_skill_that_is_not_listed_is_neither_read_nor_searched_for_the_model() {
        let fails = |out: Output| match out.error {
            Some(crate::tools::registry::ToolError::Failed(why)) => why,
            _ => panic!("answered: {}", out.content),
        };
        let ask = |t: &Tool, args: &[(&str, &str)]| {
            (t.handler)(&args.iter().map(|(k, v)| (k.to_string(), s(v))).collect(), &crate::tools::registry::Context::default())
        };
        let cat = catalog();
        let lib = Arc::new(Library::new(cat.clone(), None, ""));
        // the session has what "fix" needs, not what "crypto" needs
        let tools = library_tools_for(cat.clone(), lib.clone(), Some(&have(&["system_status"])));
        let (section, search) = (&tools[0], &tools[1]);
        // by name: the model is told what it would be told of a skill that is not there for it
        assert_eq!(
            fails(ask(section, &[("skill", "crypto"), ("section", "1")])),
            "no long skill named \"crypto\" that you may read; long skills: fix"
        );
        assert_eq!(
            fails(ask(section, &[("skill", "CRYPTO"), ("section", "One")])),
            "no long skill named \"CRYPTO\" that you may read; long skills: fix"
        );
        assert_eq!(
            fails(ask(search, &[("query", "text"), ("skill", "crypto")])),
            "skill \"crypto\" can only be used when the operator runs it"
        );
        // without a name: every long skill has the word, only the listed one is searched
        let found = ask(search, &[("query", "text")]);
        assert_eq!(found.content, "1 passage(s), found by words:\n\n--- fix, section 1: One ---\nText.\n");
        assert_eq!(ask(section, &[("skill", "fix"), ("section", "1")]).content, "fix, section 1 of 1: One\n\nText.");
        // the operator runs it (/skill, skill run): it is open for the session, as a skill the model may not invoke is
        let _ = cat.get("crypto").unwrap().expand_with("", Some(&lib));
        assert_eq!(ask(section, &[("skill", "crypto"), ("section", "1")]).content, "crypto, section 1 of 1: One\n\nText.");
        assert!(ask(search, &[("query", "text")]).content.starts_with("2 passage(s), found by words:"));
        assert!(ask(search, &[("query", "text"), ("skill", "crypto")]).content.contains("--- crypto, section 1: One ---"));
        // a session with nothing registered hides every skill that needs something; one that needs nothing stays
        let lib = Arc::new(Library::new(cat.clone(), None, ""));
        let tools = library_tools_for(cat.clone(), lib, Some(&have(&[])));
        assert_eq!(
            ask(&tools[1], &[("query", "text")]).content,
            "Nothing in the long skills matches that (). Try other words, or open a section from a table of contents."
        );
        // no session's set (Go's behaviour): what a skill needs hides nothing
        let lib = Arc::new(Library::new(cat.clone(), None, ""));
        let tools = library_tools(cat.clone(), lib);
        assert_eq!(ask(&tools[0], &[("skill", "crypto"), ("section", "1")]).content, "crypto, section 1 of 1: One\n\nText.");
        assert!(ask(&tools[1], &[("query", "text")]).content.starts_with("2 passage(s), found by words:"));
    }
}
