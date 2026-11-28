extern crate dreammaker as dm;

use dm::{FileId, lexer::*};

#[test]
fn simple_location_test() {
    let code = r#"
#define islist(thing) istype(thing, /list)

/datum/globals
    var/number = 7 + 5
    var /string = foo("Hello [ "world" ]")

    proc/Init()
        world.log <<  new/   obj()

/var/foo = bar
"#
    .trim();

    let context = Default::default();
    let located_tokens: Vec<_> = Lexer::new(&context, FileId::UNKNOWN, code.as_bytes()).collect();
    context.assert_success();

    assert_eq!(located_tokens[0].start.line, 1);
    assert_eq!(located_tokens[0].start.column, 1);

    println!("---- lexer ----");
    for token in located_tokens.iter() {
        println!(
            "{}:{}: {:?}",
            token.start.line, token.start.column, token.token
        );
    }

    let reconstructed = reconstruct(&located_tokens, false);
    if reconstructed.trim() != code {
        println!("{reconstructed}");
        panic!("Some lines differed");
    }

    println!("---- indent processor ----");
    let indented_tokens: Vec<_> = dm::IndentProcessor::new(&context, located_tokens).collect();
    context.assert_success();
    for token in indented_tokens.iter() {
        println!(
            "{}:{}: {:?}",
            token.start.line, token.start.column, token.token
        );
    }
    let reconstructed = reconstruct(&indented_tokens, true);
    println!("{reconstructed}");
}

fn reconstruct(tokens: &[LocatedToken], iffy: bool) -> String {
    let mut reconstructed = Vec::new();
    for token in tokens.iter() {
        use std::fmt::Write;

        let line = token.start.line.checked_sub(1).unwrap() as usize;
        let column = token.start.column.checked_sub(1).unwrap() as usize;

        if reconstructed.len() > line + 1 {
            panic!("line numbers went backwards");
        }
        while reconstructed.len() <= line {
            reconstructed.push(String::new());
        }

        let this_line = &mut reconstructed[line];
        if this_line.len() > column && !iffy {
            panic!(
                "column numbers went backwards: line {}, so far {:?}",
                line + 1,
                this_line
            );
        }
        while this_line.len() < column {
            this_line.push(' ');
        }
        write!(this_line, "{}", token.token).unwrap();
    }
    for each in reconstructed.iter_mut() {
        if !each.ends_with('\n') {
            each.push('\n');
        }
    }
    reconstructed.join("")
}

#[test]
fn a_var_without_a_value_is_declared_where_it_is_written() {
    // The parser reads the next token before recording a valueless var or
    // bare type declaration.
    let context = dm::Context::default();
    let code = "/datum/a\n\tvar/x\n/datum/b";
    let pp = dm::Preprocessor::from_buffer(&context, "test.dm".into(), code);
    let mut parser = dm::Parser::new(&context, pp);
    parser.enable_procs();
    let tree = parser.parse_object_tree();
    let place = |location: dm::Location| (location.line, location.column);
    let a = tree.find("/datum/a").unwrap();
    let x = a.get().vars["x"].declaration.as_ref().unwrap().location;
    assert_eq!(place(x), (2, 2));
    // A type declared on the last line is affected the same way.
    let b = tree.find("/datum/b").unwrap();
    assert_eq!(place(b.get().location), (3, 1));
}

#[test]
fn lexing_a_file_again_forgets_its_recorded_locations() {
    // The language server preprocesses an edited file again in the same
    // context.
    let context = dm::Context::default();
    let path = std::path::PathBuf::from("edited.dm");
    let lex = |code: &'static str| {
        let tokens: Vec<_> = dm::Preprocessor::from_buffer(&context, path.clone(), code).collect();
        tokens
    };
    lex("#define X\n/var/a = 1e3\n");
    let file = context.files().get_id(&path).unwrap();
    let at = |line, column| dm::Location { file, line, column };
    assert_eq!(context.first_directive(at(1, 1)..at(9, 1)), Some(at(1, 1)));
    assert_eq!(context.written_text(at(2, 10)).as_deref(), Some("1e3"));
    lex("/var/a = 1\n");
    assert_eq!(context.first_directive(at(1, 1)..at(9, 1)), None);
    assert_eq!(context.written_text(at(2, 10)), None);
}
