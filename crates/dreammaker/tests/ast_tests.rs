extern crate dreammaker as dm;

use core::panic;

use dm::Preprocessor;
use dm::ast::*;
use dm::constants::*;
use dm::objtree::ObjectTree;
use dm::*;

fn with_code<F: FnOnce(Context, ObjectTree)>(code: &'static str, f: F) {
    let context = Context::default();
    let path = std::path::PathBuf::from(r"test.dm");
    let pp = Preprocessor::from_buffer(&context, path, code.trim());
    let mut parser = Parser::new(&context, pp);
    parser.enable_procs();
    let _tree = parser.parse_object_tree();

    f(context, _tree)
}

#[test]
fn check_semicolon_in_proc_parameters() {
    with_code(
        "
#define DEF1 0x01;
#define DEF2 \"asdf\" as text;

/proc/darn(foo = DEF1, bar = DEF2, anotherarg = 1)
",
        |context, _| {
            let errors = context.errors();
            assert_eq!(errors.len(), 2);

            for error in errors.iter() {
                assert_eq!(
                    error.errortype().expect("No errortype set!"),
                    "semicolon_in_proc_parameter"
                );
            }
        },
    );
}

#[test]
fn process_scope() {
    with_code(
        "
/datum/test
    var/hell = type::base
    var/base = 10
    var/heck = type::base
    var/static/stat = 1
    var/proc_holder = type::reference()

/datum/test/proc/reference()

/datum/test/sub
    base = parent_type::base + 10
    heck = /datum/test::heck + 2

var/global/bill = 1

/proc/work()
    var/x = /datum/test::base
    var/datum/test/larry = /datum/test
    x = larry::stat
    x = /datum/test::reference()
    /datum/test::stat = 2
    ::extra()
    x = ::bill

/proc/extra()
",
        |context, tree| {
            let errors = context.errors();

            // Check for errors. DreamMaker refuses `type::` reads in a type's
            // own defaults, but they still fold.
            let sum_errors: Vec<String> = errors
                .iter()
                .filter(|e| !e.description().contains("cross-reference loop"))
                .map(|e| format!("{e}"))
                .collect();
            if !sum_errors.is_empty() {
                panic!("\n{}", sum_errors.join("\n").as_str());
            }
            let loops: Vec<u32> = errors
                .iter()
                .filter(|e| e.description().contains("cross-reference loop"))
                .map(|e| e.location().line)
                .collect();
            assert_eq!(loops, [2, 4, 6]);
            // test type::var in typedef
            let parent_type = tree.find("/datum/test").unwrap();
            let type_read = parent_type.get_value("heck").unwrap();
            let Some(constant) = type_read.constant.as_ref() else {
                panic!("Failed to constant evaluate :: operator")
            };
            if let Constant::Float(value) = constant {
                assert_eq!(*value, 10f32)
            } else {
                panic!(
                    "{} was expected to be a float, but it wasn't!",
                    type_read.constant.as_ref().unwrap()
                )
            }
            // test type::proc() in typedef
            let parent_type = tree.find("/datum/test").unwrap();
            let type_read = parent_type.get_value("proc_holder").unwrap();
            let Some(constant) = type_read.constant.as_ref() else {
                panic!("Failed to constant evaluate :: proc operator")
            };
            if let Constant::Prefab(value) = constant {
                let pop_list = value.path.to_string();
                assert_eq!(pop_list, "/datum/test/proc/reference")
            } else {
                panic!(
                    "{} was expected to be a path, but it wasn't!",
                    type_read.constant.as_ref().unwrap()
                )
            }
            //  parent_type::var in a subtype
            let child_type = tree.find("/datum/test/sub").unwrap();
            let type_read = child_type.get_value("base").unwrap();
            let Some(constant) = type_read.constant.as_ref() else {
                panic!("Failed to constant evaluate :: operator")
            };
            if let Constant::Float(value) = constant {
                assert_eq!(*value, 10f32 + 10f32)
            } else {
                panic!(
                    "{} was expected to be a float, but it wasn't!",
                    type_read.constant.as_ref().unwrap()
                )
            }
            // /datum/explicit::var in a type
            let child_type = tree.find("/datum/test/sub").unwrap();
            let type_read = child_type.get_value("heck").unwrap();
            let Some(constant) = type_read.constant.as_ref() else {
                panic!("Failed to constant evaluate :: operator")
            };
            if let Constant::Float(value) = constant {
                assert_eq!(*value, 10f32 + 2f32)
            } else {
                panic!(
                    "{} was expected to be a float, but it wasn't!",
                    type_read.constant.as_ref().unwrap()
                )
            }
            let global_procs = tree.root();
            let work_proc = global_procs.get_proc("work").unwrap();
            let work_code = work_proc
                .code
                .as_ref()
                .unwrap()
                .iter()
                .map(|statement| &statement.elem)
                .collect::<Vec<&Statement>>();
            // /datum/explicit::var
            let Statement::Var(x_init) = work_code.first().unwrap() else {
                panic!("First statement was not an expression")
            };
            let Expression::Base { term: _, follow } = x_init.value.as_ref().unwrap() else {
                panic!("/datum/test::base was NOT evaluated as a base expression")
            };
            match &follow.first().unwrap().elem {
                Follow::StaticField(field) => {
                    if field.as_str() != "base" {
                        panic!("/datum/test::base did not eval base as the var to read")
                    }
                },
                _ => panic!("/datum/test::base failed to eval :: as a static field"),
            }
            // implicit_type::variable
            let Statement::Expr(larrys_read) = work_code.get(2).unwrap() else {
                panic!("Third statement was not an expression")
            };

            let Expression::AssignOp { op: _, lhs: _, rhs } = larrys_read else {
                panic!("x = larry::stat was NOT evaluated as an assignment expression")
            };
            let Expression::Base {
                term: _,
                ref follow,
            } = **rhs
            else {
                panic!("larry::stat was NOT evaluated as a base expression")
            };
            match &follow.first().unwrap().elem {
                Follow::StaticField(field) => {
                    if field.as_str() != "stat" {
                        panic!("larry::stat did not eval stat as the var to read")
                    }
                },
                _ => panic!("larry::stat failed to eval :: as a static field"),
            }

            // /datum/explicit::proc()
            let Statement::Expr(proc_ref) = work_code.get(3).unwrap() else {
                panic!("Fourth statement was not an expression")
            };

            let Expression::AssignOp { op: _, lhs: _, rhs } = proc_ref else {
                panic!("x = /datum/test::reference() was NOT evaluated as an assignment expression")
            };
            let Expression::Base {
                term: _,
                ref follow,
            } = **rhs
            else {
                panic!("/datum/test::reference() was NOT evaluated as a base expression")
            };
            match &follow.first().unwrap().elem {
                Follow::ProcReference(proc_name) => {
                    if proc_name.as_str() != "reference" {
                        panic!(
                            "/datum/test::reference() did not eval reference() as the ref to read"
                        )
                    }
                },
                _ => panic!("/datum/test::reference() failed to eval :: as a proc reference"),
            }
            // /datum/explicit::static_var = value
            let Statement::Expr(static_set) = work_code.get(4).unwrap() else {
                panic!("Fifth statement was not an expression")
            };

            let Expression::AssignOp { op: _, lhs, rhs: _ } = static_set else {
                panic!("/datum/test::stat = 2 was NOT evaluated as an assignment expression")
            };
            let Expression::Base {
                term: _,
                ref follow,
            } = **lhs
            else {
                panic!("/datum/test::stat was NOT evaluated as a base expression")
            };
            match &follow.first().unwrap().elem {
                Follow::StaticField(field) => {
                    if field.as_str() != "stat" {
                        panic!("/datum/test::stat did not eval stat as the var to set")
                    }
                },
                _ => panic!("/datum/test::stat failed to eval :: as a static field"),
            }
            // ::global_proc()
            let Statement::Expr(static_set) = work_code.get(5).unwrap() else {
                panic!("Sixth statement was not an expression")
            };

            let Expression::Base { term, follow: _ } = static_set else {
                panic!("::extra() was NOT evaluated as a base expression")
            };
            match &term.elem {
                Term::GlobalCall(function, _) => {
                    if function.as_str() != "extra" {
                        panic!("::extra() did not eval extra as the proc to call")
                    }
                },
                _ => panic!("::extra() failed to eval :: as a global call"),
            }
            // ::global_var
            let Statement::Expr(proc_ref) = work_code.get(6).unwrap() else {
                panic!("Seventh statement was not an expression")
            };

            let Expression::AssignOp { op: _, lhs: _, rhs } = proc_ref else {
                panic!("x = ::bill was NOT evaluated as an assignment expression")
            };
            let Expression::Base {
                ref term,
                follow: _,
            } = **rhs
            else {
                panic!("::bill was NOT evaluated as a base expression")
            };
            match &term.elem {
                Term::GlobalIdent(field) => {
                    if field.as_str() != "bill" {
                        panic!("::bill did not eval bill as the global var to read")
                    }
                },
                _ => panic!("::bill failed to eval :: as a global var read"),
            }
        },
    )
}

#[test]
fn return_type_union() {
    // https://github.com/SpaceManiac/SpacemanDMM/issues/385
    with_code(
        "
/proc/returns_num_or_text() as num | text
    ",
        |context, tree| {
            context.assert_success();

            assert_eq!(
                tree.root()
                    .get_proc("returns_num_or_text")
                    .unwrap()
                    .get_declaration()
                    .unwrap()
                    .return_type,
                ProcReturnType::InputType(InputType::NUM | InputType::TEXT),
            );
        },
    );
}

#[test]
fn return_type_list() {
    // https://github.com/SpaceManiac/SpacemanDMM/issues/399
    with_code(
        "
/proc/returns_list() as list
    ",
        |context, tree| {
            context.assert_success();

            assert_eq!(
                tree.root()
                    .get_proc("returns_list")
                    .unwrap()
                    .get_declaration()
                    .unwrap()
                    .return_type,
                ProcReturnType::InputType(InputType::LIST),
            );
        },
    );
}

#[test]
fn proc_operator_slash() {
    // https://github.com/SpaceManiac/SpacemanDMM/issues/399
    with_code(
        "
/datum/operator/proc/foo()
/datum/operator/()
/datum/operator/=()
/datum/operator
    proc/bar()
    ",
        |context, tree| {
            context.assert_success();

            eprintln!("{:#?}", tree.expect("/datum").procs);

            tree.expect("/datum/operator").get_proc("foo").unwrap();
            tree.expect("/datum").get_proc("operator/").unwrap();
            tree.expect("/datum").get_proc("operator/=").unwrap();
            tree.expect("/datum/operator").get_proc("bar").unwrap();
        },
    );
}

#[test]
fn proc_operator_equivalence() {
    with_code(
        "
/datum/proc/operator~=(other)
/datum/proc/operator~!(other)
/datum/proc/after()
    ",
        |context, tree| {
            context.assert_success();

            tree.expect("/datum").get_proc("operator~=").unwrap();
            tree.expect("/datum").get_proc("operator~!").unwrap();
            tree.expect("/datum").get_proc("after").unwrap();
        },
    );
}

#[test]
fn for_key_value_with_as() {
    // https://github.com/SpaceManiac/SpacemanDMM/issues/421 - 'as' keyword in for-key-value loops
    with_code(
        "
/proc/test()
    var/alist/foo = list()
    for (var/index as num, C in foo)
        world << index
    ",
        |context, tree| {
            context.assert_success();

            let proc = tree.root().get_proc("test").unwrap();
            let code = proc.get().code.as_ref().unwrap();

            if let Statement::ForKeyValue(ref fkv) = code[1].elem {
                assert!(fkv.key_input_type.is_some());
                assert_eq!(fkv.key_input_type.unwrap(), InputType::NUM);
            } else {
                panic!("Expected ForKeyValue statement, got {:?}", code[1].elem);
            }
        },
    );
}

#[test]
fn for_key_value_assigns_to_any_place() {
    with_code(
        "
/datum/w
    var/y
    var/datum/w/n
    var/static/s
/proc/test(datum/w/a, list/l, b)
    for (l[1], b in l)
        return
    for (b, l[1] in l)
        return
    for (a.y, a.n.y in l)
        return
    for (a::s, null in l)
        return
    for (var/k, a.y in l)
        return
    for (b, k in l)
        return
",
        |context, tree| {
            context.assert_success();
            let proc = tree.root().get_proc("test").unwrap();
            let code = proc.get().code.as_ref().unwrap();
            let name = |var: &ForListVar| match var {
                ForListVar::Name(name) => Some(name.as_str().to_owned()),
                ForListVar::Place(Expression::Base { .. }) => None,
                other => panic!("expected a place, got {other:?}"),
            };
            let vars: Vec<_> = code
                .iter()
                .map(|statement| match &statement.elem {
                    Statement::ForKeyValue(kv) => (name(&kv.key), name(&kv.value)),
                    other => panic!("expected ForKeyValue, got {other:?}"),
                })
                .collect();
            let named = |n: &str| Some(n.to_owned());
            assert_eq!(
                vars,
                [
                    (None, named("b")),
                    (named("b"), None),
                    (None, None),
                    (None, None),
                    (named("k"), None),
                    (named("b"), named("k")),
                ]
            );
        },
    );
}

#[test]
fn for_key_value_operators_still_need_a_variable() {
    with_code(
        "
/proc/key(a, b, list/l)
    for (a + 1, b in l)
        return
/proc/value(a, b, list/l)
    for (a, b + 1 in l)
        return
",
        |context, _| {
            let errors: Vec<_> = context
                .errors()
                .iter()
                .map(|e| e.description().to_owned())
                .collect();
            assert_eq!(
                errors,
                [
                    "for-list must start with variable",
                    "value must be a variable in a for (key, value) statement",
                ]
            );
        },
    );
}

#[test]
fn for_with_an_empty_first_part() {
    // An empty initial clause before a semicolon is discarded.
    with_code(
        "
/proc/test(a, b)
    for (; a < 5; a++)
        b++
    for (, a < 5, a++)
        b++
    for (;;)
        break
    for (; a < 5; a++, b++)
        b++
    ",
        |context, tree| {
            // The discarded clause is reported.
            let warnings: Vec<_> = context
                .errors()
                .iter()
                .map(|e| (e.location().line, e.severity(), e.errortype()))
                .collect();
            assert_eq!(
                warnings,
                [
                    (2, Severity::Warning, Some("for_empty_init")),
                    (8, Severity::Warning, Some("for_empty_init")),
                ]
            );

            let proc = tree.root().get_proc("test").unwrap();
            let code = proc.get().code.as_ref().unwrap();
            let parts = |n: usize| match &code[n].elem {
                Statement::ForLoop {
                    init, test, inc, ..
                } => (init.is_some(), test.is_some(), inc.is_some()),
                Statement::ForInfinite { .. } => (false, false, false),
                other => panic!("expected ForLoop, got {other:?}"),
            };
            // Parsed as `for (a < 5; a++)`, using the comparison as the initializer
            // and `a++` as the condition.
            assert_eq!(parts(0), (true, true, false));
            // Comma separators preserve the empty initializer.
            assert_eq!(parts(1), (false, true, true));
            assert_eq!(parts(2), (false, false, false));
            // Parsed as `for (a < 5; a++; b++)`.
            assert_eq!(parts(3), (true, true, true));
        },
    );
}

#[test]
fn for_forms_dreammaker_reads_differently_are_errors() {
    // Each is an error, and the rest of the proc is still parsed.
    with_code(
        "
/proc/test(a, b)
    for (; a < 5; )
        b++
    for (a = 5; )
        b++
    for (;; a++)
        b++
    for (; a; var/c = 1)
        b++
    for (a = 5; ; )
        break
    for (a = 5; ; a++)
        break
    return 7
    ",
        |context, tree| {
            let errors: Vec<_> = context
                .errors()
                .iter()
                .map(|e| (e.location().line, e.description().to_owned()))
                .collect();
            let starts = |line: u32, start: &str| {
                errors
                    .iter()
                    .any(|(l, d)| *l == line && d.starts_with(start))
            };
            assert_eq!(errors.len(), 4, "{errors:?}");
            assert!(starts(2, "ambiguous `for (; x; )`"), "{errors:?}");
            assert!(starts(4, "ambiguous `for (x; )`"), "{errors:?}");
            assert!(starts(6, "ambiguous `for (;; x)`"), "{errors:?}");
            assert!(starts(8, "invalid `for (; a; b)`"), "{errors:?}");
            let proc = tree.root().get_proc("test").unwrap();
            let code = proc.get().code.as_ref().unwrap();
            assert_eq!(code.len(), 7);
            assert!(matches!(code[6].elem, Statement::Return(Some(_))));
        },
    );
}

#[test]
fn proc_first_line() {
    // The body's first debug line includes empty macro expansions.
    with_code(
        "
#define EMPTY
#define CALL(a, b) world.log << list(a, b)
/proc/macro()
\tEMPTY
\treturn 1
/proc/semicolon()
\t;
\treturn 1
/proc/doc()
\t/// doc
\treturn 1
/proc/call_macro()
\tCALL(1,
\t\t2)
/proc/braces() {
\treturn 1
}
/proc/one_line() return 1
/proc/empty()
\t// comment

/datum/a
\tproc/last()

/datum/b
",
        |_, tree| {
            let first_line = |ty: &str, name: &str| {
                let ty = if ty.is_empty() {
                    tree.root()
                } else {
                    tree.find(ty).unwrap()
                };
                ty.get().procs[name].value[0].first_line
            };
            assert_eq!(first_line("", "macro"), Some(4));
            assert_eq!(first_line("", "semicolon"), Some(7));
            assert_eq!(first_line("", "doc"), Some(11));
            assert_eq!(first_line("", "call_macro"), Some(13));
            assert_eq!(first_line("", "braces"), Some(15));
            assert_eq!(first_line("", "one_line"), Some(18));
            assert_eq!(first_line("", "empty"), Some(22));
            assert_eq!(first_line("/datum/a", "last"), Some(25));
        },
    );
}

#[test]
fn proc_lines_read_on() {
    // Debug locations include source lookahead, multiline constructs, and
    // operators.
    with_code(
        "
#define EMPTY
/proc/p(x)
\tvar/s = \"[x]\"
\tEMPTY
\tif(f(1,
\t\t2))
\t\tf(b = 2,
\t\t\tc = 3)
#if 0
\t\tf(9)
#endif
\t/// doc
\tx = x + \\
\t\t1
\tx = {\"a
[x]
b\"}
",
        |_, tree| {
            let v = &tree.root().get().procs["p"].value[0];
            let lines = |table: &[(Location, u32)]| {
                table.iter().map(|(l, n)| (l.line, *n)).collect::<Vec<_>>()
            };
            assert_eq!(lines(&v.next_lines), [(3, 4), (5, 9), (7, 9), (13, 15)]);
            // Condition parentheses and initializer calls retain their end locations.
            assert_eq!(lines(&v.end_lines), [(5, 6), (5, 6), (7, 8), (15, 17)]);
            assert_eq!(lines(&v.operator_lines), [(14, 13)]);
        },
    );
}

#[test]
fn proc_first_line_without_the_preprocessor() {
    // Tokens directly from the lexer carry real end locations, which must
    // not be mistaken for synthetic indentation tokens.
    let code = "/proc/semicolon()\n\t;\n\treturn 1\n/proc/braces() {\n\treturn 1\n}\n/proc/empty()\n\t// comment\n\n/proc/after()\n\treturn 2\n";
    let context = Context::default();
    let lexer = Lexer::new(
        &context,
        context.register_file(std::path::Path::new("test.dm")),
        code.as_bytes(),
    );
    let indents = IndentProcessor::new(&context, lexer);
    let mut parser = Parser::new(&context, indents);
    parser.enable_procs();
    let tree = parser.parse_object_tree();
    let first_line = |name: &str| tree.root().get().procs[name].value[0].first_line;
    assert_eq!(first_line("semicolon"), Some(2));
    assert_eq!(first_line("braces"), Some(4));
    assert_eq!(first_line("empty"), Some(10));
}

#[test]
fn parameters_record_a_leading_slash() {
    with_code(
        "
/proc/p(/obj/a, obj/b, var/obj/c, d)
    return
",
        |context, tree| {
            context.assert_success();
            let proc = &tree.root().get().procs["p"].value[0];
            let absolute: Vec<bool> = proc.parameters.iter().map(|p| p.absolute).collect();
            assert_eq!(absolute, [true, false, false, false]);
        },
    );
}

#[test]
fn proc_lines_do_not_depend_on_where_expansions_are_located() {
    let code = "
#define EMPTY
#define CALL(a, b) world.log << list(a, b)
/proc/p(x)
\tCALL(1,
\t\t2)
\tx = x + CALL(3,
\t\t4)
\tif (CALL(5,
\t\t6))
\t\tEMPTY
\tCALL(7,
\t\t8)
/proc/q()
\tCALL(1,
\t\t2)
"
    .trim();
    let parse = |at_closing_line: bool| {
        let context = Context::default();
        context.set_expansions_at_closing_line(at_closing_line);
        let pp = Preprocessor::from_buffer(&context, "test.dm".into(), code);
        let mut parser = Parser::new(&context, pp);
        parser.enable_procs();
        let tree = parser.parse_object_tree();
        context.assert_success();
        ["p", "q"].map(|name| {
            let v = &tree.root().get().procs[name].value[0];
            let code = v.code.as_ref().unwrap();
            let statements: Vec<u32> = code.iter().map(|s| s.location.line).collect();
            let tables = (
                v.first_line,
                v.next_lines.iter().map(|(_, l)| *l).collect::<Vec<_>>(),
                v.end_lines.iter().map(|(_, l)| *l).collect::<Vec<_>>(),
                v.operator_lines.iter().map(|(_, l)| *l).collect::<Vec<_>>(),
            );
            (statements, tables)
        })
    };
    let [(at_name, p_tables), (_, q_tables)] = parse(false);
    let [(at_closing, p_closing), (_, q_closing)] = parse(true);
    // Statements start at the macro's name, or at the closing parenthesis.
    assert_eq!(at_name, [4, 6, 8, 11]);
    assert_eq!(at_closing, [5, 6, 8, 12]);
    assert_eq!(p_tables, p_closing);
    assert_eq!(q_tables, q_closing);
}

#[test]
fn switch_without_cases() {
    with_code(
        "
/proc/test(a)
    switch (a)
    return 1
",
        |context, tree| {
            context.assert_success();
            let proc = tree.root().get_proc("test").unwrap();
            let code = proc.get().code.as_ref().unwrap();
            match &code[0].elem {
                Statement::Switch { cases, default, .. } => {
                    assert!(cases.is_empty());
                    assert!(default.is_none());
                },
                other => panic!("expected Switch, got {other:?}"),
            }
            assert!(matches!(code[1].elem, Statement::Return(Some(_))));
        },
    );
}

#[test]
fn switch_with_cases_leaves_no_indentation_hint() {
    with_code(
        "
/proc/a(x)
    switch(x)
        if(1)
            return
    var/y = = 2
",
        |context, _| {
            let errors = context.errors();
            assert!(!errors.is_empty());
            for error in errors.iter() {
                for note in error.notes() {
                    assert!(
                        !note.description().contains("indentation"),
                        "unexpected note: {}",
                        note.description()
                    );
                }
            }
        },
    );
}

#[test]
fn for_loop_with_mixed_separators() {
    with_code(
        "
/proc/test(a, b)
    for (a = 0; a < 5, a++)
        b++
    for (a = 0, a < 5; a++)
        b++
",
        |context, tree| {
            context.assert_success();
            let proc = tree.root().get_proc("test").unwrap();
            let code = proc.get().code.as_ref().unwrap();
            assert_eq!(code.len(), 2);
            for statement in code.iter() {
                match &statement.elem {
                    Statement::ForLoop {
                        init, test, inc, ..
                    } => assert!(init.is_some() && test.is_some() && inc.is_some()),
                    other => panic!("expected ForLoop, got {other:?}"),
                }
            }
        },
    );
}

#[test]
fn for_in_keeps_its_type_clause() {
    with_code(
        "
/proc/test()
    for (var/m as mob in world)
        return m
",
        |context, tree| {
            context.assert_success();
            let proc = tree.root().get_proc("test").unwrap();
            let code = proc.get().code.as_ref().unwrap();
            match &code[0].elem {
                Statement::ForList(for_list) => {
                    assert_eq!(for_list.input_type, Some(InputType::MOB));
                },
                other => panic!("expected ForList, got {other:?}"),
            }
        },
    );
}

#[test]
fn for_in_assigns_to_any_place() {
    with_code(
        "
/datum/w
    var/y
    var/datum/w/n
    var/static/s
/proc/test(datum/w/a, list/l)
    for (a.y in list(5))
        return
    for (a.n.y in list(5))
        return
    for (a::s in list(5))
        return
    for (a::s.y in list(5))
        return
    for (l[1] as anything in list(5))
        return
    for (a.y)
        return
    for (var/x in list(5))
        return
    for (x in list(5))
        return
",
        |context, tree| {
            context.assert_success();
            let proc = tree.root().get_proc("test").unwrap();
            let code = proc.get().code.as_ref().unwrap();
            let vars: Vec<_> = code
                .iter()
                .map(|statement| match &statement.elem {
                    Statement::ForList(for_list) => match &for_list.var {
                        ForListVar::Name(name) => Some(name.as_str()),
                        ForListVar::Place(Expression::Base { .. }) => None,
                        other => panic!("expected a place, got {other:?}"),
                    },
                    other => panic!("expected ForList, got {other:?}"),
                })
                .collect();
            assert_eq!(
                vars,
                [None, None, None, None, None, None, Some("x"), Some("x")]
            );
        },
    );
}

#[test]
fn for_ranges_assign_to_any_place() {
    with_code(
        "
/datum/w
    var/y
    var/datum/w/n
    var/static/s
/proc/test(datum/w/a, list/l)
    for (a.y = 1 to 3)
        return
    for (a.y in 1 to 3)
        return
    for (a.n.y in 1 to 3 step 2)
        return
    for (a.y as num in 1 to 3)
        return
    for (a::s = 1 to 3)
        return
    for (l[1] = 1 to 3 step 2)
        return
    for (null in 1 to 3)
        return
    for (var/x = 1 to 3)
        return
    for (x in 1 to 3)
        return
",
        |context, tree| {
            context.assert_success();
            let proc = tree.root().get_proc("test").unwrap();
            let code = proc.get().code.as_ref().unwrap();
            let vars: Vec<_> = code
                .iter()
                .map(|statement| match &statement.elem {
                    Statement::ForRange(for_range) => match &for_range.var {
                        ForListVar::Name(name) => (Some(name.as_str()), for_range.step.is_some()),
                        ForListVar::Place(Expression::Base { .. }) => {
                            (None, for_range.step.is_some())
                        },
                        other => panic!("expected a place, got {other:?}"),
                    },
                    other => panic!("expected ForRange, got {other:?}"),
                })
                .collect();
            assert_eq!(
                vars,
                [
                    (None, false),
                    (None, false),
                    (None, true),
                    (None, false),
                    (None, false),
                    (None, true),
                    (None, false),
                    (Some("x"), false),
                    (Some("x"), false),
                ]
            );
        },
    );
}

#[test]
fn for_ranges_keep_their_type_clause() {
    with_code(
        "
/datum/w
    var/datum/w/n
/proc/test(datum/w/a)
    for (a.n as num in 1 to 3)
        return
    for (var/datum/w/q as anything in 1 to 3)
        return
    for (a.n in 1 to 3)
        return
    for (a.n = 1 to 3)
        return
",
        |context, tree| {
            context.assert_success();
            let proc = tree.root().get_proc("test").unwrap();
            let code = proc.get().code.as_ref().unwrap();
            let types: Vec<_> = code
                .iter()
                .map(|statement| match &statement.elem {
                    Statement::ForRange(for_range) => for_range.input_type,
                    other => panic!("expected ForRange, got {other:?}"),
                })
                .collect();
            assert_eq!(
                types,
                [Some(InputType::NUM), Some(InputType::ANYTHING), None, None]
            );
        },
    );
}

#[test]
fn for_loops_over_other_expressions_parse_as_places() {
    with_code(
        "
#define N 1
#define M(x) x
/proc/test(a)
    for (\"s[a]\")
        return
    for (-a)
        return
    for (-\"s\")
        return
    for (- 1)
        return
    for (-N)
        return
    for (M(-)1)
        return
",
        |context, tree| {
            context.assert_success();
            let proc = tree.root().get_proc("test").unwrap();
            let code = proc.get().code.as_ref().unwrap();
            for statement in code.iter() {
                assert!(
                    matches!(&statement.elem, Statement::ForList(f) if matches!(f.var, ForListVar::Place(_))),
                    "{:?}",
                    statement.elem
                );
            }
        },
    );
}

#[test]
fn for_loop_operators_still_need_a_variable() {
    with_code(
        "
/datum/w
    var/y
/proc/in_list(datum/w/a)
    for (a + 1 in list(5))
        return
/proc/in_range(datum/w/a)
    for (a + 1 in 1 to 3)
        return
/proc/assigned_range(datum/w/a)
    for (a + 1 = 1 to 3)
        return
/proc/literal_in_list()
    for (0 in list(5))
        return
/proc/literal_in_range()
    for (\"x\" = 1 to 3)
        return
/proc/literal_key()
    for (/datum, b in list(5))
        return
/proc/parenthesized_literal()
    for ((1))
        return
/proc/parenthesized_string()
    for ((\"s\") in list(5))
        return
/proc/negative_number()
    for (-1)
        return
/proc/negative_float_in_range()
    for (-1.5 = 1 to 3)
        return
",
        |context, _| {
            let errors: Vec<_> = context
                .errors()
                .iter()
                .map(|e| e.description().to_owned())
                .collect();
            assert_eq!(errors.len(), 10, "{errors:?}");
            assert!(
                errors
                    .iter()
                    .all(|e| e.starts_with("for-list must start with variable")),
                "{errors:?}"
            );
        },
    );
}

fn catch_parameters(code: &'static str) -> Vec<Box<[Expression]>> {
    let mut params = vec![];
    with_code(code, |context, tree| {
        context.assert_success();
        let proc = tree.root().get_proc("test").unwrap();
        for statement in proc.get().code.as_ref().unwrap().iter() {
            if let Statement::TryCatch { catch_params, .. } = &statement.elem {
                params.push(catch_params.clone());
            }
        }
    });
    params
}

fn catch_var(expr: &Expression) -> Option<&CatchVar> {
    match expr {
        Expression::Base { term, .. } => match &term.elem {
            Term::CatchVar(var) => Some(var),
            Term::Expr(inner) => catch_var(inner),
            Term::List(args) | Term::Call(_, args) => args.iter().find_map(catch_var),
            _ => None,
        },
        Expression::AssignOp { lhs, .. } => catch_var(lhs),
        _ => None,
    }
}

#[test]
fn catch_parameters_are_expressions() {
    let params = catch_parameters(
        r#"
/proc/test(datum/a, list/l)
    try
    catch(var/datum/e = 1)
    try
    catch(a.n)
    try
    catch(a/n)
    try
    catch(l[1])
    try
    catch((a))
    try
    catch(.)
    try
    catch(/a)
    try
    catch()
"#,
    );
    let var = catch_var(&params[0][0]).unwrap();
    assert_eq!(var.name.as_str(), "e");
    assert_eq!(var.var_type.type_path.to_string(), "/datum");
    assert!(matches!(params[0][0], Expression::AssignOp { .. }));
    assert!(matches!(
        &params[1][..],
        [Expression::Base { follow, .. }]
            if matches!(follow[..], [Spanned { elem: Follow::Field(PropertyAccessKind::Dot, _), .. }])
    ));
    assert!(matches!(
        &params[2][..],
        [Expression::BinaryOp {
            op: BinaryOp::Div,
            ..
        }]
    ));
    assert!(matches!(
        &params[3][..],
        [Expression::Base { follow, .. }]
            if matches!(follow[..], [Spanned { elem: Follow::Index(..), .. }])
    ));
    for i in 4..7 {
        assert!(
            matches!(&params[i][..], [Expression::Base { .. }]),
            "{:?}",
            params[i]
        );
    }
    assert!(params[7].is_empty());
}

#[test]
fn catch_parameters_declare_variables_anywhere() {
    let params = catch_parameters(
        r#"
/proc/test()
    try
    catch((var/e))
    try
    catch(-(var/e))
    try
    catch(list((var/e)))
    try
    catch((var/e) = 1)
    try
    catch(var/e.)
    try
    catch(var/list/e[3])
    try
    catch(var/e[])
    try
    catch(var.e)
    try
    catch(var:e)
    try
    catch(var/static/e)
"#,
    );
    let vars: Vec<&CatchVar> = params.iter().map(|p| catch_var(&p[0]).unwrap()).collect();
    assert!(vars.iter().all(|var| var.name.as_str() == "e"));
    assert!(vars[4].then_dot && !vars[0].then_dot);
    assert_eq!(vars[5].sizes.len(), 1);
    assert!(matches!(vars[6].sizes[..], [None]));
    assert!(vars[9].var_type.flags.is_static());
}

#[test]
fn catch_parameters_follow_dreammakers_separators() {
    let params = catch_parameters(
        r#"
/proc/test(datum/a, b)
    try
    catch(a.)
    try
    catch(a:)
    try
    catch(a.n.)
    try
    catch(a.n:)
    try
    catch(a.n..)
    try
    catch(b;)
    try
    catch(b;;)
    try
    catch(;)
    try
    catch(var/e;)
"#,
    );
    let follows = |i: usize| match &params[i][0] {
        Expression::Base { follow, .. } => follow
            .iter()
            .map(|f| f.elem.nameof().unwrap_or("?").to_owned())
            .collect::<Vec<_>>(),
        other => panic!("{other:?}"),
    };
    assert!(follows(0).is_empty() && follows(1).is_empty());
    assert_eq!(follows(2), ["n"]);
    assert_eq!(follows(3), ["n"]);
    assert_eq!(follows(4), ["n", "."]);
    assert_eq!(params[5].len(), 1);
    assert_eq!(params[6].len(), 1);
    assert!(params[7].is_empty());
    assert!(catch_var(&params[8][0]).is_some());
}

#[test]
fn catch_parameters_refuse_what_dreammaker_refuses() {
    for param in [
        "var .e",
        "var. e",
        "var: e",
        "var/ e",
        "var / e",
        "var/datum /e",
        "var/e:",
        "var/e/",
        "var/e/ = 1",
        "a;b",
        "var.datum.e",
        "var.datum.t.e",
        "var.datum:e",
    ] {
        let code: &'static str = Box::leak(
            format!("/datum/t\n/proc/test(a, b)\n    try\n    catch({param})\n").into_boxed_str(),
        );
        assert!(has_error(code), "{param}");
    }
    // A definition after the proc does not count, nor does a mention.
    for code in [
        "/proc/test()\n    try\n    catch(var.datum.e)\n/datum/t\n",
        "/proc/y(obj/o)\n/proc/test()\n    var/obj/o\n    try\n    catch(var.obj.e)\n",
        "/datum/t\n/proc/test()\n    try\n    catch(var.datum)\n",
        "/datum/t\n/proc/test()\n    try\n    catch(var:datum.e)\n",
    ] {
        assert!(!has_error(code), "{code}");
    }
}

#[test]
fn colon_follows_a_literal() {
    with_code(
        r#"
/proc/test(a)
    return "abc":g()
    return "[a]abc":y
    return {"abc"}:g()
    return @"abc":g()
    return 1:y
    return 1.5:g()
    return a ? "a":"b"
    return a ? 1:a
"#,
        |context, tree| {
            context.assert_success();
            let proc = tree.root().get_proc("test").unwrap();
            let code = proc.get().code.as_ref().unwrap();
            let returned = |i: usize| match &code[i].elem {
                Statement::Return(Some(expr)) => expr,
                other => panic!("expected return, got {other:?}"),
            };
            for i in 0..6 {
                match returned(i) {
                    Expression::Base { follow, .. } => assert!(
                        matches!(
                            follow[..],
                            [Spanned {
                                elem: Follow::Call(PropertyAccessKind::Colon, ..)
                                    | Follow::Field(PropertyAccessKind::Colon, _),
                                ..
                            }]
                        ),
                        "{follow:?}"
                    ),
                    other => panic!("expected a colon follow, got {other:?}"),
                }
            }
            for i in 6..8 {
                assert!(
                    matches!(returned(i), Expression::TernaryOp { .. }),
                    "{:?}",
                    returned(i)
                );
            }
        },
    );
}

#[test]
fn colon_after_a_name_follows_it_in_a_ternary_first_branch() {
    with_code(
        r#"
/datum/var/y
/proc/g()
/proc/test(a, list/l)
    return a ? g().y:y : 2
    return a ? l[1].y:y : 2
    return a ? null:y : 2
    return a ? l[g().y:y] : 2
    return a ? l[l[1].y:y] : 2
    return a ? "[g().y:y]" : 2
    return a ? 1 : a ? l[null:y] : 2
"#,
        |context, _| context.assert_success(),
    );
    for code in [
        "/proc/g()\n/proc/test(a)\n    return a ? g():y : 2\n",
        "/proc/test(a, list/l)\n    return a ? l[1]:y : 2\n",
        "/datum/var/y\n/proc/test(a, datum/b)\n    return a ? b::y:y : 2\n",
    ] {
        with_code(code, |context, _| {
            assert!(!context.errors().is_empty(), "{code}");
        });
    }
}

#[test]
fn colon_follows_a_literal_in_a_ternary_else_branch() {
    with_code(
        r#"
/proc/test(a, b, list/l)
    return a ? 1 : "x":len
    return a ? 1 : b ? 2 : "x":len
    return a ? (b ? 1 : "x":len) : 2
    return a ? 1 : l[a ? 1 : "x":len]
    return "[a ? 1 : "x":len]"
"#,
        |context, tree| {
            context.assert_success();
            let proc = tree.root().get_proc("test").unwrap();
            let code = proc.get().code.as_ref().unwrap();
            let mut follows = 0;
            for statement in code.iter() {
                let Statement::Return(Some(expr)) = &statement.elem else {
                    panic!("expected return, got {:?}", statement.elem);
                };
                fn count(expr: &Expression, follows: &mut usize) {
                    match expr {
                        Expression::Base { term, follow } => {
                            if let Term::String(_) = term.elem {
                                if let [
                                    Spanned {
                                        elem: Follow::Field(PropertyAccessKind::Colon, name),
                                        ..
                                    },
                                ] = &follow[..]
                                {
                                    assert_eq!(name.as_str(), "len");
                                    *follows += 1;
                                }
                            }
                            match &term.elem {
                                Term::Expr(inner) => count(inner, follows),
                                Term::InterpString(_, parts) => {
                                    for (part, _) in parts.iter() {
                                        count(part.as_ref().unwrap(), follows);
                                    }
                                },
                                _ => {},
                            }
                            for each in follow.iter() {
                                if let Follow::Index(_, index) = &each.elem {
                                    count(index, follows);
                                }
                            }
                        },
                        Expression::TernaryOp { cond, if_, else_ } => {
                            count(cond, follows);
                            count(if_, follows);
                            count(else_, follows);
                        },
                        Expression::BinaryOp { lhs, rhs, .. }
                        | Expression::AssignOp { lhs, rhs, .. } => {
                            count(lhs, follows);
                            count(rhs, follows);
                        },
                    }
                }
                count(expr, &mut follows);
            }
            assert_eq!(follows, 5);
        },
    );
    for code in ["/proc/test(a)\n    return a ? a ? 1 : \"x\":y : 2\n"] {
        with_code(code, |context, _| {
            assert!(!context.errors().is_empty(), "{code}");
        });
    }
}

#[test]
fn ternary_waits_for_its_colon_through_brackets_and_string_embeds() {
    for code in [
        "/proc/test(a, list/l)\n    return a ? l[a ? 1 : \"x\":len] : 2\n",
        "/proc/test(a, list/l)\n    return a ? l[\"x\":len] : 2\n",
        "/proc/test(a)\n    return a ? \"[a ? 1 : \"x\":len]\" : 2\n",
    ] {
        with_code(code, |context, _| {
            assert!(!context.errors().is_empty(), "{code}");
        });
    }
}

#[test]
fn line_breaks_inside_brackets_continue_the_statement() {
    with_code(
        "
/proc/f()
    return 1
/proc/test(list/l)
    ++l[
    f()]
    l[
    f()
    ] = 1
    var/list/z[
    5]
    return l?[
    1][
    f(
            1)]
",
        |context, tree| {
            context.assert_success();
            let proc = tree.root().get_proc("test").unwrap();
            let code = proc.get().code.as_ref().unwrap();
            assert_eq!(code.len(), 4, "{code:?}");
        },
    );
}

#[test]
fn indentation_changes_inside_brackets_are_errors() {
    for code in [
        "
/proc/test(list/l)
    ++l[
        1]
",
        "
/proc/test(list/l)
    if (l)
        ++l[
    1]
",
    ] {
        with_code(code, |context, _| {
            assert_eq!(context.errors().len(), 1, "{code}");
        });
    }
}

#[test]
fn line_breaks_inside_brackets_only_after_the_open_or_before_the_close() {
    with_code(
        r#"
/proc/f(a)
    return 1
/proc/test(list/l, a)
    l[
    f()
    ] = 1
    l[l[
    1]
    ] = 2
    l[f(
    1)
    ] = 3
    var/x = "[l[
    1]]"
    return x
"#,
        |context, _| context.assert_success(),
    );
    for code in [
        "/proc/test(list/l, a)\n    l[1 +\n    2] = 3\n",
        "/proc/test(list/l, a)\n    l[1\n    + 2] = 3\n",
        "/proc/test(list/l, a)\n    l[a ?\n    1 : 2] = 3\n",
        "/proc/test(list/l, a)\n    l[a.\n    len] = 3\n",
        "/proc/test(list/l, a)\n    l[-\n    1] = 3\n",
        "/proc/test(list/l, a)\n    l[l[1]\n    + 1] = 3\n",
    ] {
        with_code(code, |context, _| {
            assert!(!context.errors().is_empty(), "{code}");
        });
    }
}

#[test]
fn doc_comments_inside_brackets_do_not_end_the_statement() {
    with_code(
        r#"
/proc/test(list/l)
    l[1
    /// before the close
    ] = 2
    l[
    /// after the open
    1] = 3
    l[1
    /// one
    /// two
    ] = 4
"#,
        |context, _| context.assert_success(),
    );
    with_code(
        "/proc/test(list/l)\n    l[1\n    /// doc\n    + 2] = 3\n",
        |context, _| assert!(!context.errors().is_empty()),
    );
}

#[test]
fn locate_and_input_lists_end_at_a_ternary_colon() {
    with_code(
        r#"
/proc/test(a, b)
    var/x = a ? locate(/datum) in "x":b
    var/y = a ? input("x") in 1:b
    return list(x, y)
"#,
        |context, tree| {
            context.assert_success();
            let proc = tree.root().get_proc("test").unwrap();
            let code = proc.get().code.as_ref().unwrap();
            for statement in &code[..2] {
                match &statement.elem {
                    Statement::Var(var) => assert!(
                        matches!(var.value, Some(Expression::TernaryOp { .. })),
                        "{:?}",
                        var.value
                    ),
                    other => panic!("expected var, got {other:?}"),
                }
            }
        },
    );
}

#[test]
fn empty_arguments_are_omitted_terms() {
    with_code(
        "
/proc/f(a, b, c)
/proc/test()
    f(1, , 3)
    f(, 2)
    f(1, )
    f(,)
    f(1, , )
    f(null, 2)
",
        |context, tree| {
            context.assert_success();
            let proc = tree.root().get_proc("test").unwrap();
            let code = proc.get().code.as_ref().unwrap();
            let args = |n: usize| -> Vec<bool> {
                match &code[n].elem {
                    Statement::Expr(Expression::Base { term, .. }) => match &term.elem {
                        Term::Call(_, args) => args
                            .iter()
                            .map(|arg| {
                                matches!(
                                    arg,
                                    Expression::Base { term, .. } if term.elem == Term::Omitted
                                )
                            })
                            .collect(),
                        other => panic!("expected a call, got {other:?}"),
                    },
                    other => panic!("expected a call, got {other:?}"),
                }
            };
            // Whether each argument is empty: an omitted argument keeps its
            // position.
            assert_eq!(args(0), [false, true, false]);
            assert_eq!(args(1), [true, false]);
            // A trailing comma adds no argument. In DreamMaker,
            // `list(1, )` has one element and `list(1, , )` has two.
            assert_eq!(args(2), [false]);
            assert_eq!(args(3), [true]);
            assert_eq!(args(4), [false, true]);
            // A written `null` is not an empty argument.
            assert_eq!(args(5), [false, false]);
        },
    );
}

#[test]
fn a_missing_else_arm_is_an_omitted_term() {
    with_code(
        "
/proc/test(a)
    return f(a ? 1 :)
",
        |_, tree| {
            let code = tree
                .root()
                .get_proc("test")
                .unwrap()
                .get()
                .code
                .clone()
                .unwrap();
            match &code[0].elem {
                Statement::Return(Some(Expression::Base { term, .. })) => match &term.elem {
                    Term::Call(_, args) => match &args[0] {
                        Expression::TernaryOp { else_, .. } => {
                            assert_eq!(else_.as_term(), Some(&Term::Omitted))
                        },
                        other => panic!("expected a conditional, got {other:?}"),
                    },
                    other => panic!("expected a call, got {other:?}"),
                },
                other => panic!("expected a return, got {other:?}"),
            }
        },
    );
}

#[test]
fn a_missing_else_arm_at_the_end_of_a_statement_is_an_error() {
    for code in [
        "/proc/test(a)\n    var/x = a ? 1 :\n    world << x\n",
        "/proc/test(a)\n    return a ? 1 :\n",
        "/proc/test(a)\n    if (a) return a ? 1 :;\n",
    ] {
        with_code(code, |context, _| {
            let errors = context.errors();
            assert!(
                errors.iter().any(|e| e.severity() == Severity::Error
                    && e.description().contains("end of a statement")),
                "{code}: {:?}",
                errors
                    .iter()
                    .map(|e| e.description().to_owned())
                    .collect::<Vec<_>>()
            );
        });
    }
}

#[test]
fn list_sizes_in_declarations_are_their_own_term() {
    with_code(
        "
/datum/var/L[3]
/proc/test()
    var/A[2]
    var/B[2][][3]
    var/C[]
    var/D[2] = list(1)
    var/E = new /list(2)
",
        |context, tree| {
            context.assert_success();
            let sizes = |value: Option<&Expression>| -> Option<usize> {
                match value?.as_term()? {
                    Term::SizedList(sizes) => Some(sizes.len()),
                    _ => None,
                }
            };
            let code = tree
                .root()
                .get_proc("test")
                .unwrap()
                .get()
                .code
                .clone()
                .unwrap();
            let declared = |n: usize| match &code[n].elem {
                Statement::Var(var) => sizes(var.value.as_ref()),
                other => panic!("expected a var statement, got {other:?}"),
            };
            assert_eq!(declared(0), Some(1));
            // Sizes left empty are omitted.
            assert_eq!(declared(1), Some(2));
            assert_eq!(declared(2), None);
            // An initializer replaces the sizes, which are kept apart.
            assert_eq!(declared(3), None);
            assert_eq!(declared(4), None);
            let list_sizes = |n: usize| match &code[n].elem {
                Statement::Var(var) => var.list_sizes.len(),
                other => panic!("expected a var statement, got {other:?}"),
            };
            assert_eq!(list_sizes(0), 0);
            assert_eq!(list_sizes(3), 1);
            assert_eq!(list_sizes(4), 0);

            let datum = tree.find("/datum").unwrap();
            let value = &datum.get().vars["L"].value;
            assert_eq!(sizes(value.expression.as_ref()), Some(1));
            // A type's sized list folds as `new /list(3)` does.
            assert_eq!(
                value.constant,
                Some(Constant::New {
                    type_: Some(Box::new(Pop::from(AbsolutePath::from("/list")))),
                    args: Some(vec![(Constant::Float(3.0), None)].into()),
                })
            );
        },
    );
}

#[test]
fn declaration_flags_after_the_type() {
    with_code(
        "
/proc/test()
    var/list/static/after_type
    var/static/list/before_type
",
        |context, tree| {
            context.assert_success();
            let proc = tree.root().get_proc("test").unwrap();
            let code = proc.get().code.as_ref().unwrap();
            for statement in code.iter() {
                let Statement::Var(var) = &statement.elem else {
                    panic!("expected a var statement, got {:?}", statement.elem);
                };
                assert!(var.var_type.flags.is_static(), "{} is not static", var.name);
                assert_eq!(
                    var.var_type.type_path.to_string(),
                    "/list",
                    "{}'s type",
                    var.name
                );
            }
        },
    );
}

#[test]
fn declaration_flags_after_the_type_in_parameters() {
    with_code(
        "
/proc/test(list/static/param)
    var/list/tmp/local
",
        |context, tree| {
            let proc = tree.root().get_proc("test").unwrap();
            let param = &proc.get().parameters[0];
            assert!(param.var_type.flags.is_static());
            assert_eq!(param.var_type.type_path.to_string(), "/list");
            // The flags reach the warnings that depend on them.
            let errors = context.errors();
            let mut types: Vec<_> = errors.iter().filter_map(|e| e.errortype()).collect();
            types.sort();
            assert_eq!(types, ["static_in_proc_parameter", "tmp_no_effect"]);
        },
    );
}

#[test]
fn raw_strings_match_their_escaped_equivalents() {
    with_code(
        r#"
#define S(x) #x
/datum/a
    var/raw_backslash = @"a\b"
    var/backslash = "a\\b"
    var/raw_bracket = @"x[y]"
    var/bracket = "x\[y]"
    var/raw_quote = @{"q"q"}
    var/quote = "q\"q"
    var/stringified_quote = S("hi")
    var/quote_in_code = "\"hi\""
"#,
        |context, tree| {
            context.assert_success();
            let ty = tree.find("/datum/a").unwrap();
            let term = |name: &str| match ty.get().vars[name].value.expression.as_ref() {
                Some(Expression::Base { term, .. }) => term.elem.clone(),
                other => panic!("{name}: unexpected {other:?}"),
            };
            for name in ["backslash", "bracket", "quote"] {
                assert_eq!(term(&format!("raw_{name}")), term(name), "{name}");
            }
            // Macro stringification produces raw strings too.
            assert_eq!(term("stringified_quote"), term("quote_in_code"));
        },
    );
}

#[test]
fn alist_is_distinct_from_list() {
    with_code(
        "
/datum/a
    var/assoc = alist(1, 2)
    var/plain = list(1, 2)
",
        |context, tree| {
            context.assert_success();
            let ty = tree.find("/datum/a").unwrap();
            let term = |name: &str| match ty.get().vars[name].value.expression.as_ref() {
                Some(Expression::Base { term, .. }) => term.elem.clone(),
                other => panic!("{name}: unexpected {other:?}"),
            };
            assert!(matches!(term("assoc"), Term::Alist(args) if args.len() == 2));
            assert!(matches!(term("plain"), Term::List(args) if args.len() == 2));
            let constant = |name: &str| ty.get().vars[name].value.constant.clone();
            assert!(matches!(
                constant("assoc"),
                Some(Constant::Call(ConstFn::Alist, args)) if args.len() == 2
            ));
            assert!(matches!(constant("plain"), Some(Constant::List(args)) if args.len() == 2));
        },
    );
}

#[test]
fn a_var_declared_twice_on_one_type_is_an_error() {
    with_code(
        "
/client
    var/name2 = 1
/client/var/name2 = 2
/datum/a
    var/v
/datum/a/b
    v = 3
/datum/a/b/var/v
/datum/c/var/w
/datum/c/var/w
/datum/m/var/k
/datum/m/var/k = 1
/client/var/eye
/client/var/eye
/atom/var/tmp/pixel_x
",
        |context, _| {
            let errors = context.errors();
            let duplicates: Vec<String> = errors
                .iter()
                .filter(|e| e.description().starts_with("duplicate definition"))
                .map(|e| {
                    let notes: Vec<u32> = e.notes().iter().map(|n| n.location().line).collect();
                    let at = e.location();
                    format!("{}:{}: {} {notes:?}", at.line, at.column, e.description())
                })
                .collect();
            // Line numbers are relative to the trimmed input. Subtype overrides
            // and a single redeclaration of a built-in are allowed.
            assert_eq!(
                duplicates,
                [
                    "3:1: duplicate definition of var/name2 [2]",
                    "10:1: duplicate definition of var/w [9]",
                    "12:1: duplicate definition of var/k [11]",
                    "14:1: duplicate definition of var/eye [13]",
                    "8:1: duplicate definition of var/v [5]",
                ]
            );
        },
    );
}

#[test]
fn proc_body_counts_are_reported_through_the_context() {
    with_code(
        "
/proc/parses()
    return 1
/proc/fails()
    return pick(1, , 2)
",
        |context, _| {
            assert_eq!(
                context.proc_bodies(),
                ProcBodies {
                    parsed: 1,
                    failed: 1
                }
            );
            assert_eq!(
                context.proc_bodies().to_string(),
                "parsed 1/2 proc bodies (50%)"
            );
            assert!(
                context
                    .errors()
                    .iter()
                    .any(|error| error.severity() == Severity::Error)
            );
        },
    );
}

fn diagnostics_with(setup: impl FnOnce(&Context), code: &'static str) -> (Vec<String>, ObjectTree) {
    let context = Context::default();
    setup(&context);
    let path = std::path::PathBuf::from(r"test.dm");
    let pp = Preprocessor::from_buffer(&context, path, code.trim());
    let mut parser = Parser::new(&context, pp);
    parser.enable_procs();
    let tree = parser.parse_object_tree();
    let diagnostics = context
        .errors()
        .iter()
        .map(|e| {
            format!(
                "{}:{} {:?} {}",
                e.location().line,
                e.location().column,
                e.severity(),
                e.description()
            )
        })
        .collect();
    (diagnostics, tree)
}

const EMPTY_PARENS: &str = "
/proc/f(a)
/proc/accepted(a, list/l)
    f(())
    f(1, ())
    new /datum(())
    call(/proc/f)(())
    .(())
    CRASH(())
    l[()] = 1
    a = list(())
    a = l[()]
    a = \"[()]\"
    a = a ? () : 1
    a = a ? 1 : ()
    return ()
/proc/refused(a, list/l)
    var/x = ()
    a = 1 + ()
    a = ()
    if (()) return
    f(a = ())
    a = list(\"k\" = ())
    a = ().y
    a = -()
    a = (())
";

#[test]
fn empty_parentheses_are_missing_expressions() {
    let (diagnostics, _) = diagnostics_with(|_| {}, EMPTY_PARENS);
    let refused: Vec<_> = diagnostics
        .iter()
        .filter(|d| d.ends_with("Error missing expression"))
        .collect();
    assert_eq!(refused.len(), 22, "{diagnostics:#?}");
    assert_eq!(diagnostics.len(), 22, "{diagnostics:#?}");
}

#[test]
fn empty_parentheses_before_516_1682_are_omitted_where_dreammaker_allowed_them() {
    let (diagnostics, tree) = diagnostics_with(|c| c.set_pre_1682_empty_parens(true), EMPTY_PARENS);
    let warnings = diagnostics
        .iter()
        .filter(|d| d.contains(" Warning "))
        .count();
    let errors: Vec<_> = diagnostics
        .iter()
        .filter(|d| d.contains(" Error "))
        .map(|d| {
            d.split(' ')
                .next()
                .unwrap()
                .split(':')
                .next()
                .unwrap()
                .parse::<u32>()
                .unwrap()
        })
        .collect();
    assert_eq!(warnings, 13, "{diagnostics:#?}");
    assert_eq!(
        errors,
        [17, 18, 19, 20, 21, 22, 23, 24, 25],
        "{diagnostics:#?}"
    );

    let code = tree
        .root()
        .get_proc("accepted")
        .unwrap()
        .get()
        .code
        .clone()
        .unwrap();
    assert_eq!(code.last().unwrap().elem, Statement::Return(None));
    match &code[0].elem {
        Statement::Expr(Expression::Base { term, .. }) => match &term.elem {
            Term::Call(_, args) => assert_eq!(args[0].as_term(), Some(&Term::Omitted)),
            other => panic!("expected a call, got {other:?}"),
        },
        other => panic!("expected a call, got {other:?}"),
    }
}

#[test]
fn an_operator_after_a_missing_else_arm_is_an_error() {
    let (diagnostics, _) = diagnostics_with(
        |_| {},
        "
/proc/refused(a, b, list/l)
    a = a ? 1 : + 1
    a = a ? 1 : +1
    a = a ? 1 : == 2
    a = a ? 1 : && 2
    a = a ? 1 : in l
    a = a ? 1 : ** 2
    a = a ? 1 : ? 2 : 3
    a = a ? b ? 1 : : 2
    a = a ? 1 : += 1
    a = a ? 1 :
/proc/accepted(a, list/l)
    a = a ? 1 : - 1
    a = (a ? 1 :) + 1
    a = list(a ? 1 :, 2)
    a = l[a ? 1 :]
    a = \"[a ? 1 :]\"
",
    );
    let errors: Vec<_> = diagnostics
        .iter()
        .filter(|d| d.contains(" Error "))
        .collect();
    assert_eq!(errors.len(), 10, "{diagnostics:#?}");
    for (line, error) in (2..).zip(&errors) {
        assert!(error.starts_with(&format!("{line}:")), "{diagnostics:#?}");
    }
}

#[test]
fn macros_that_spell_a_negative_number_are_literal_loop_variables() {
    let refused = [
        "NEG",
        "NEGF",
        "M(-1)",
        "MN(1)",
        "P(-1)",
        "M(NEG)",
        "C(-, 1)",
        "NEG in l",
        "NEG = 1 to 2",
    ];
    let accepted = [
        "NEGS", "-N", "M(- 1)", "M(-)1", "-M(1)", "MN(N)", "MNS(1)", "M(-N)", "-NEG", "M2(-, 1)",
    ];
    for (header, wanted) in refused
        .iter()
        .map(|h| (h, true))
        .chain(accepted.iter().map(|h| (h, false)))
    {
        let code = format!(
            "
#define NEG -1
#define NEGS - 1
#define NEGF -1.5
#define N 1
#define M(x) x
#define MN(x) -x
#define MNS(x) - x
#define P(x) (x)
#define C(a, b) a##b
#define M2(x, y) x y
/proc/test(list/l)
    for ({header})
        return
"
        );
        let (diagnostics, _) = diagnostics_with(|_| {}, Box::leak(code.into_boxed_str()));
        let refused = diagnostics.iter().any(|d| d.contains(" Error "));
        assert_eq!(refused, wanted, "for ({header}): {diagnostics:#?}");
    }
}

#[test]
fn for_loops_over_any_expression_without_a_list() {
    let accepted = [
        "a + 1",
        "1 + 1",
        "\"a\" + \"b\"",
        "a ? 1 : 2",
        "a == 1",
        "a && b",
        "a = 1",
        "a += 1",
        "a.y = 1",
        "a + f(1)",
        "a to b",
        "a + 1 to 3",
        "var/x = 1",
        "var/x to 3",
        "a < 3",
    ];
    let refused = [
        "a + 1 as num",
        "a + 1 in list(1)",
        "a + 1 in 1 to 3",
        "a + 1 = 1 to 3",
        "a || b in list(1)",
        "1",
        "-1",
    ];
    for (header, wanted) in accepted
        .iter()
        .map(|h| (h, false))
        .chain(refused.iter().map(|h| (h, true)))
    {
        let code = format!(
            "
/datum/w
    var/y
/proc/f(a)
/proc/test(datum/w/a, b)
    for ({header})
        return
"
        );
        let (diagnostics, tree) = diagnostics_with(|_| {}, Box::leak(code.into_boxed_str()));
        let refused = diagnostics.iter().any(|d| d.contains(" Error "));
        assert_eq!(refused, wanted, "for ({header}): {diagnostics:#?}");
        if !wanted {
            let code = tree
                .root()
                .get_proc("test")
                .unwrap()
                .get()
                .code
                .clone()
                .unwrap();
            match &code[0].elem {
                Statement::ForList(f) => {
                    assert!(f.in_list.is_none() && f.input_type.is_none(), "{f:?}");
                    if header.starts_with("var/") {
                        assert_eq!(f.var.declared_name().map(|n| n.as_str()), Some("x"));
                    }
                },
                other => panic!("for ({header}): {other:?}"),
            }
        }
    }
}

#[test]
fn range_loops_record_their_keyword() {
    with_code(
        "
/datum/w
    var/y
/proc/test(datum/w/a, x)
    for (var/i = 1 to 3)
        return
    for (var/i in 1 to 3)
        return
    for (x = 1 to 3 step 2)
        return
    for (x in 1 to 3)
        return
    for (a?.y = 1 to 3)
        return
    for (a?.y in 1 to 3 step 2)
        return
",
        |context, tree| {
            context.assert_success();
            let code = tree
                .root()
                .get_proc("test")
                .unwrap()
                .get()
                .code
                .clone()
                .unwrap();
            let keywords: Vec<_> = code
                .iter()
                .map(|s| match &s.elem {
                    Statement::ForRange(range) => range.keyword,
                    other => panic!("expected a range loop, got {other:?}"),
                })
                .collect();
            use RangeKeyword::*;
            assert_eq!(keywords, [Assign, In, Assign, In, Assign, In]);
        },
    );
}

#[test]
fn a_range_loop_step_is_a_single_term() {
    let accepted = [
        "2",
        "-1",
        "-1.5",
        "NEG",
        "(2 - 1)",
        "s",
        "d.n",
        "d.x.n",
        "d:n",
        "d?.n",
        "d?:n",
        "d.g()",
        "d:g()",
        "l[2]",
        "l[f(9)]",
        "l[1].n",
        "l[1].g()",
        "d.n[1]",
        "\"ab\"[1]",
        "2[1]",
        "\"x\"",
        "\"[s]\"",
        "\"[s]\"[1]",
        "null",
        "1.5",
        "global.gs",
        "global.gs++",
        "/datum/d::n",
        "d::n",
        "d::l[1]",
        "s++",
        "s--",
        "d.n++",
        "\"ab\"++",
        "src",
        "src[1]",
        ".",
        ".[1]",
        "(f(1))",
        "(l)[1]",
        "(l)[1][2]",
        "(d).g()",
        "l?[2]",
        "l?[1][2]",
        "d?.g()",
        "d?.g()[1]",
        "d?.l[1]",
        "l[1]?.g()",
        "f(1).n",
        "d.g().n",
        "d.g()?.n",
        "d.g().h()",
        "l[1].g()[1]",
        "..()",
        ".()",
        "s = 2",
        "s += 1",
        "2 = 3",
        "d.n = 3",
    ];
    let refused = [
        "- 1",
        "-s",
        "-N",
        "!s",
        "~s",
        "++s",
        "-d.n",
        "-f(1)",
        "-(s)",
        "-l[2]",
        "2 - 1",
        "s - 2",
        "f(1)",
        "f(1) + 1",
        "s * 2",
        "s ? 1 : 2",
        "s == 2",
        "s in l",
        "list(1)",
        "new /datum/d",
        "abs(s)",
        "call(/proc/f)(1)",
        "global.f()",
        "l[1][2]",
        "d.g()[1]",
        "l[1]++",
        "s++.n",
        "(s)++",
        "d::n++",
        "d?.n++",
        "l[1]::n",
        "d.g()::n",
    ];
    for step in ["s = 2", "s += 1"] {
        let code =
            format!("/proc/test(x, s)\n    for (x in 1 to 10 step {step})\n        return\n");
        let (diagnostics, _) = diagnostics_with(|_| {}, Box::leak(code.into_boxed_str()));
        assert!(
            diagnostics.iter().any(|d| d.contains(" Error ")),
            "in, step {step}: {diagnostics:#?}"
        );
    }
    for (step, wanted) in accepted
        .iter()
        .map(|h| (h, false))
        .chain(refused.iter().map(|h| (h, true)))
    {
        let code = format!(
            "
#define NEG -1
#define N 1
/datum/d
    var/n = 2
    var/datum/d/x
    var/list/l
    proc/g()
    proc/h()
var/gs = 2
/proc/f(a)
/datum/d/proc/test(s, datum/d/d, list/l)
    for (var/i = 1 to 10 step {step})
        return
"
        );
        let (diagnostics, tree) = diagnostics_with(|_| {}, Box::leak(code.into_boxed_str()));
        let refused = diagnostics.iter().any(|d| d.contains(" Error "));
        assert_eq!(refused, wanted, "step {step}: {diagnostics:#?}");
        if !wanted {
            let code = tree
                .find("/datum/d")
                .unwrap()
                .get_proc("test")
                .unwrap()
                .get()
                .code
                .clone()
                .unwrap();
            let Statement::ForRange(range) = &code[0].elem else {
                panic!("step {step}: {:?}", code[0].elem);
            };
            assert_eq!(
                matches!(range.step, Some(Expression::AssignOp { .. })),
                step.contains('='),
                "step {step}: {range:?}"
            );
        }
    }
}

#[test]
fn sized_declarations_in_for_headers_loop_over_an_element() {
    let place = |var: &ForListVar| match var {
        ForListVar::Place(Expression::Base { term, follow }) => {
            assert_eq!(term.elem, Term::Ident("L".into()));
            assert!(
                follow
                    .iter()
                    .all(|f| matches!(f.elem, Follow::Index(ListAccessKind::Normal, _)))
            );
            follow.len()
        },
        other => panic!("expected a place, got {other:?}"),
    };
    with_code(
        "
/proc/f(a)
/proc/test(list/a)
    for (var/L[3] in a)
        return
    for (var/obj/L[f(9)] as anything in a)
        return
    for (var/L[2][3] in a)
        return
    for (var/L[3])
        return
    for (var/L[3] = 1 to 2)
        return
    for (var/L[3] in 1 to 2)
        return
    for (var/L[3], w in a)
        return
    for (var/L[3] = 5)
        return
    for (var/L[3]; L; L = null)
        return
",
        |context, tree| {
            context.assert_success();
            let code = tree
                .root()
                .get_proc("test")
                .unwrap()
                .get()
                .code
                .clone()
                .unwrap();
            let sizes: Vec<usize> = code[..8]
                .iter()
                .map(|s| match &s.elem {
                    Statement::ForList(f) => {
                        assert!(f.var_type.is_some());
                        match &f.var {
                            ForListVar::Place(Expression::AssignOp { lhs, .. }) => {
                                place(&ForListVar::Place((**lhs).clone()))
                            },
                            var => place(var),
                        }
                    },
                    Statement::ForRange(f) => {
                        assert!(f.var_type.is_some());
                        place(&f.var)
                    },
                    Statement::ForKeyValue(f) => {
                        assert!(f.var_type.is_some());
                        place(&f.key)
                    },
                    other => panic!("{other:?}"),
                })
                .collect();
            assert_eq!(sizes, [1, 1, 2, 1, 1, 1, 1, 1]);
            match &code[8].elem {
                Statement::ForLoop {
                    init: Some(init), ..
                } => match &**init {
                    Statement::Var(var) => {
                        assert_eq!(var.value, None);
                        assert_eq!(var.list_sizes.len(), 1);
                    },
                    other => panic!("{other:?}"),
                },
                other => panic!("{other:?}"),
            }
        },
    );
    let (diagnostics, _) = diagnostics_with(
        |_| {},
        "
/proc/test(list/a)
    for (var/L[] in a)
        return
",
    );
    assert!(
        diagnostics.iter().any(|d| d.contains(" Error ")),
        "{diagnostics:#?}"
    );
}

#[test]
fn local_var_blocks_declare_each_name() {
    with_code(
        "
/datum/t
/proc/test()
    var
        a
        b = 2
        datum/t/c
        datum/t
            d
        e[3]
    var/static
        f = 1
    var {g; h}
    var/
        i
    if (1)
        var/datum
            j
",
        |context, tree| {
            context.assert_success();
            let proc = tree.root().get_proc("test").unwrap();
            let code = proc.get().code.as_ref().unwrap();
            let mut declared = vec![];
            for statement in code.iter() {
                let vars = match &statement.elem {
                    Statement::Vars(vars) => vars.clone(),
                    Statement::If { arms, .. } => match &arms[0].1[0].elem {
                        Statement::Vars(vars) => vars.clone(),
                        other => panic!("expected var block, got {other:?}"),
                    },
                    other => panic!("expected var block, got {other:?}"),
                };
                for var in vars {
                    declared.push(format!(
                        "{} {}{}{}",
                        var.name,
                        var.var_type.type_path,
                        if var.var_type.flags.is_static() {
                            " static"
                        } else {
                            ""
                        },
                        if var.value.is_some() { " =" } else { "" },
                    ));
                }
            }
            assert_eq!(
                declared,
                [
                    "a ",
                    "b  =",
                    "c /datum/t",
                    "d /datum/t",
                    "e /list =",
                    "f  static =",
                    "g ",
                    "h ",
                    "i ",
                    "j /datum",
                ]
            );
        },
    );
}

fn has_error(code: &'static str) -> bool {
    let mut found = false;
    with_code(code, |context, _| {
        found = context
            .errors()
            .iter()
            .any(|e| e.severity() == Severity::Error);
    });
    found
}

#[test]
fn whitespace_or_a_macro_end_around_a_field_access_is_refused() {
    let header = "
/datum/s
    var/n
    var/datum/s/d
    var/list/l
/proc/g() return new /datum/s
#define NAME q
#define CALL(x) x
#define BODY(x) x?.d
#define LEN n
";
    let accepted = [
        "return q.n + q:n + q?.n + q?:n",
        "return q.LEN",
        "return (NAME).n",
        "return NAME[1] + NAME++",
        "return CALL(q) == CALL(q.n)",
        "return q?.d ?.n",
        "return q?.d ?:n",
        "return BODY(q)?.n",
        "return q ? 1: 2",
        "return q ? q : 2",
        "return q ? q :2",
    ];
    let refused = [
        "return q .n",
        "return q. n",
        "return q ?.n",
        "return q?. n",
        "return q.d ?:n",
        "return q :n",
        "return g() .n",
        "return NAME.n",
        "return NAME:n",
        "return NAME?.n",
        "return CALL(q).n.d",
        "return q ? q: 2",
        "return q ? q.n: 2",
        "return max(q\n        .n, 1)",
    ];
    for (body, expected) in accepted
        .iter()
        .map(|b| (b, false))
        .chain(refused.iter().map(|b| (b, true)))
    {
        let code: &'static str =
            Box::leak(format!("{header}/proc/test(datum/s/q)\n    {body}\n").into_boxed_str());
        assert_eq!(has_error(code), expected, "{body}");
    }
}

#[test]
fn continuations_and_comments_around_a_field_access_are_not_whitespace() {
    let header = "/datum/s\n    var/n\n    var/datum/s/d\n";
    for (code, refused) in [
        (
            "/proc/test(datum/s/q)\n    return q.d\\\n        .n\n",
            false,
        ),
        ("/proc/test(datum/s/q)\n    return q.d\\\n.n\n", false),
        ("/proc/test(datum/s/q)\n    return q.\\\n        n\n", false),
        ("/proc/test(datum/s/q)\n    return q.d/**/.n\n", false),
        ("/proc/test(datum/s/q)\n    return q.d./**/n\n", false),
        ("/proc/test(datum/s/q)\n    return q.d /**/.n\n", true),
        (
            "/proc/test(datum/s/q)\n    return q.d \\\n        .n\n",
            true,
        ),
        (
            "#define M(x) x.d\\\n.n\n/proc/test(datum/s/q)\n    return M(q)\n",
            false,
        ),
        (
            "#define M(x) x.d/* c */.n\n/proc/test(datum/s/q)\n    return M(q)\n",
            false,
        ),
        (
            "#define M(x) x.d\\\n    .n\n/proc/test(datum/s/q)\n    return M(q)\n",
            true,
        ),
        (
            "#define M(x) x.d.\\\n    n\n/proc/test(datum/s/q)\n    return M(q)\n",
            true,
        ),
        ("/proc/test(datum/s/q)\n    return q.d\\\n\t:n\n", false),
        ("/proc/test(datum/s/q)\n    return q.d\\\n :n\n", false),
        (
            "#define FM(x) x\n/proc/test(datum/s/q, a)\n    return FM(a ? q\\\n: 1)\n",
            false,
        ),
        (
            "#define FM(x) x\n/proc/test(datum/s/q, a)\n    return FM(a ? q.d\\\n\t:q)\n",
            false,
        ),
        (
            "#define FM(x) x\n/proc/test(datum/s/q)\n    return FM(q.d\\\n.n)\n",
            true,
        ),
        (
            "#define FM(x) x\n/proc/test(datum/s/q)\n    return FM(q.\\\nn)\n",
            true,
        ),
        (
            "#define M(x) x?/**/.n\n/proc/test(datum/s/q)\n    return M(q)\n",
            false,
        ),
        (
            "#define M(x) x?\\\n:n\n/proc/test(datum/s/q)\n    return M(q)\n",
            false,
        ),
        (
            "#define FM(x) x\n/proc/test(datum/s/q)\n    return FM(q?/**/.n)\n",
            false,
        ),
        (
            "#define FM(x) x\n/proc/test(datum/s/q)\n    return FM(q?\\\n.n)\n",
            true,
        ),
        ("/proc/test(datum/s/q)\n    return q?/**/.n\n", true),
    ] {
        let code: &'static str = Box::leak(format!("{header}{code}").into_boxed_str());
        assert_eq!(has_error(code), refused, "{code}");
    }
}

#[test]
fn macro_arguments_take_line_breaks_only_where_dreammaker_joins_them() {
    let header = "
#define M1(a) world.log << (a)
#define M2(a, b) world.log << (a + b)
#define SHOW(x, y) world.log << \"[x[y]]\"
#define ASSERT(c, r) if(!(c)) world.log << \"fail: [r || \"none\"]\"
/proc/f(x) return x
";
    let accepted = [
        "M1(\n            1)",
        "M1(\n    1)",
        "M2(1,\n            2)",
        "M2(1,\n\n            2)",
        "M2(\n            1,\n            2)",
        "M1(max(1,\n            2))",
        "M1(f(1\n            ))",
        "M1(list(1)[max(1,\n            2)])",
        "M1(f(list(1)[\n            1]))",
        "M1(\"[max(1,\n            2)]\")",
        "SHOW(l,\n1)",
        "SHOW(l,\n            1)",
        "ASSERT(l,\n    \"got [l[1]]\")",
    ];
    let refused = [
        "M2(1\n            , 2)",
        "M1(1\n            )",
        "M1(1 +\n            2)",
        "M1(1\n            + 2)",
        "M1(list(1)[\n            1])",
        "M1(\"[\n            1]\")",
        "M2(1,\n            /// doc\n            2)",
        "ASSERT(l, \"got [l[\n        1]]\")",
    ];
    for (call, expected) in accepted
        .iter()
        .map(|c| (c, false))
        .chain(refused.iter().map(|c| (c, true)))
    {
        let code: &'static str = Box::leak(
            format!("{header}/proc/test(list/l)\n    if(l)\n        {call}\n    return 2\n")
                .into_boxed_str(),
        );
        assert_eq!(has_error(code), expected, "{call}");
    }
}

#[test]
fn string_embed_line_breaks_follow_the_line_after_the_string() {
    // Each case is the statement inside `if(l)`, with `^` and a digit for a
    // line break and the next line's indentation in tabs, then the lines
    // after it.
    fn case(statement: &str, after: &str) -> &'static str {
        let statement = statement
            .split('^')
            .enumerate()
            .map(|(i, part)| {
                if i == 0 {
                    part.to_owned()
                } else {
                    let tabs = part[..1].parse().unwrap();
                    format!("\n{}{}", "\t".repeat(tabs), &part[1..])
                }
            })
            .collect::<String>();
        Box::leak(
            format!("#define Q 1\n/proc/test(list/l)\n\tif(l)\n\t\t{statement}\n{after}")
                .into_boxed_str(),
        )
    }
    let next_inside = "\t\tworld.log << 3\n\treturn 2\n";
    let next_outside = "\treturn 2\n";
    let next_proc = "/proc/y()\n\treturn 1\n";
    let accepted = [
        (r#"world.log << "[l[^21]]""#, next_inside),
        (r#"world.log << "[l[1^2]]""#, next_inside),
        (r#"world.log << "[l[^21]]" + "x""#, next_outside),
        (r#"world.log << "[l[^21]]"; world.log << 1"#, next_outside),
        (r#"world.log << "[l[^11]]""#, next_outside),
        (r#"world.log << "[l[^11]]" // c"#, next_outside),
        (r#"world.log << "[l[^11]]" /// d"#, next_outside),
        (r#"world.log << "[l[^11]]""#, next_proc),
        (r#"world.log << "[l[^11]]""#, ""),
        (r#"world.log << "[l[^11]]""#, "\n\t\t// c\n\treturn 2\n"),
        (r#"world.log << "[l[^21]]""#, "#undef Q\n\treturn 2\n"),
        (r#"world.log << "[max(1,^02)]""#, next_inside),
        (r#"world.log << length("[l[^21]]")"#, next_outside),
        (r#"world.log << max(1, "[l[^01]]"^0)"#, next_outside),
        (r#"world.log << max("[l[^41]]",^32)"#, next_outside),
        (r#"world.log << l["[l[^21]]"]"#, next_outside),
        (r#"world.log << "[l["[l[^11]]"]]""#, next_outside),
        (r#"world.log << "[l[^11]][l[^11]]""#, next_outside),
        (r#"f("[l[^01]]", 2)"#, next_outside),
        (r#"f(g("[l[^31]]"), 2)"#, next_outside),
        (r#"f(g("[l[^11]]"))"#, next_outside),
        (r#"world.log << ("[l[^01]]" + "a")"#, next_outside),
        (r#"f(l["[l[^31]]"], 2)"#, next_outside),
        (r#"world.log << "a[f("[l[^31]]", 2)]b""#, next_outside),
        (
            r#"world.log << "a[f("b[g("[l[^01]]", 2)]", 2)]c""#,
            next_outside,
        ),
        (r#"world.log << "[l //c]""#, next_outside),
        (r#"world.log << "[l //c\^0]""#, next_outside),
    ];
    let refused = [
        (r#"world.log << "[l[^21]]""#, next_outside),
        (r#"world.log << "[l[^21]]""#, next_proc),
        (r#"world.log << "[l[^21]]""#, ""),
        (r#"world.log << "[l[^11]]""#, next_inside),
        (r#"world.log << "[l[^11]]" + "x""#, next_outside),
        (r#"world.log << "[l[^11]]""#, "#undef Q\n\treturn 2\n"),
        (r#"world.log << "[l[^01]]""#, next_outside),
        (r#"world.log << "[^2l[1]]""#, next_inside),
        (r#"world.log << "[l[1]^2]""#, next_inside),
        (r#"world.log << "[l[1] +^21]""#, next_inside),
        (r#"world.log << length("[^2l[1]]")"#, next_inside),
        (r#"world.log << length("[l[^11]]")"#, next_outside),
        (r#"world.log << max(1, "[l[1] +^21]",^32)"#, next_outside),
        (r#"world.log << "[l[^11]][l[^21]]""#, next_outside),
        (r#"f(2, "[l[^01]]")"#, next_outside),
        (r#"if("[l[^11]]") return"#, next_outside),
    ];
    for (statement, after) in accepted {
        let code = case(statement, after);
        assert!(!has_error(code), "{code}");
    }
    for (statement, after) in refused {
        let code = case(statement, after);
        assert!(has_error(code), "{code}");
    }
}

#[test]
fn string_embed_line_breaks_in_braces_follow_the_braces() {
    for (code, expected) in [
        (
            "/proc/test(list/l)\n\tif(l) {\n\t\tworld.log << \"[l[\n\t\t1]]\"\n\t}\n",
            false,
        ),
        (
            "/proc/test(list/l)\n\tif(l) {\n\t\tworld.log << \"[l[\n\t1]]\"\n\t}\n",
            true,
        ),
        (
            "/proc/test(list/l)\n\tif(l) {\n\t\tworld.log << \"[l[\n\t1]]\" }\n\treturn 2\n",
            false,
        ),
        (
            "/proc/test(list/l)\n\tif(l) {\n\t\tworld.log << \"[l[\n\t\t1]]\" }\n\treturn 2\n",
            true,
        ),
        (
            "/proc/test(list/l)\n\tif(l) {\n\t\tworld.log << \"[l[\n\t\t1]]\"; }\n\treturn 2\n",
            false,
        ),
        (
            "/proc/test(list/l) { world.log << \"[l[\n\t\t1]]\"; return }\n",
            false,
        ),
        (
            "/proc/test(list/l) { world.log << \"[l[\n1]]\"; return }\n",
            true,
        ),
        (
            "/proc/test(list/l)\n\tif(l) { world.log << \"[l[\n\t\t1]]\"; return }\n",
            false,
        ),
        (
            "/proc/test(list/l)\n\tif(l) { world.log << \"[l[\n\t1]]\"; return }\n",
            true,
        ),
        (
            "/proc/test(list/l)\n\tif(l) { if(l) { world.log << \"[l[\n\t\t\t1]]\"; return }; return 2 }\n",
            false,
        ),
        (
            "/proc/test(list/l)\n\tif(l) { if(l) { world.log << \"[l[\n\t\t1]]\"; return }; return 2 }\n",
            true,
        ),
        (
            "/proc/test(list/l) { if(l) { world.log << \"[l[\n\t\t1]]\" } }\n",
            false,
        ),
        (
            "/proc/test(list/l) { if(l) { world.log << \"[l[\n1]]\" } }\n",
            true,
        ),
    ] {
        assert_eq!(has_error(code), expected, "{code}");
    }
}

#[test]
fn ternaries_wait_inside_parentheses_before_515_1646() {
    let parses = |body: &str, pre_1646: bool| {
        let context = Context::default();
        context.set_pre_1646_ternary_waits(pre_1646);
        let code = format!(
            "/datum/t\n    var/n\n    proc/g() return src\n/proc/f(x, y) return x\n/proc/test(a, datum/t/b)\n    return {body}\n"
        );
        let pp = Preprocessor::from_buffer(&context, "test.dm".into(), code);
        let mut parser = Parser::new(&context, pp);
        parser.enable_procs();
        parser.parse_object_tree();
        !context
            .errors()
            .iter()
            .any(|e| e.severity() == Severity::Error)
    };
    for body in [
        r#"a ? (a ? 1 : "x":len) : 2"#,
        r#"a ? max("x":len, 1) : 2"#,
        r#"a ? f("x":len, 1) : 2"#,
        r#"a ? list("x":len) : 2"#,
        r#"a ? list("x" = "x":len) : 2"#,
        r#"a ? ("x":len) : 2"#,
        r#"a ? (b.g():n) : 2"#,
        r#"a ? new /datum/t("x":len) : 2"#,
        r#"a ? locate("x":len) : 2"#,
        r#"a ? b.g("x":len) : 2"#,
        r#"a ? b?.g("x":len) : 2"#,
        r#"a ? call(/proc/f)("x":len) : 2"#,
    ] {
        assert!(parses(body, false), "{body}");
        assert!(!parses(body, true), "{body}");
    }
    for body in [
        r#"("x":len)"#,
        r#"max("x":len, 1)"#,
        "a ? (b:n) : 2",
        "a ? (null:len) : 2",
        "a ? (a ? 1 : 2) : 3",
        r#"a ? 1 : max("x":len, 1)"#,
    ] {
        assert!(parses(body, false), "{body}");
        assert!(parses(body, true), "{body}");
    }
}
