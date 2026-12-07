//! Detection of cross-reference loops in variable default initializers.
//!
//! DreamMaker compiles all variable defaults on a type together (including
//! static and global variables declared on that type) and compiles each global
//! variable's initializer on its own. A `/type::name` or `/type::proc()` read
//! in an initializer forces that target type's defaults to compile first, and
//! reading a global variable by name forces that global to compile first.
//! Finding a needed initializer already in progress is an error, so a read is
//! rejected if and only if it lies on a dependency cycle. Starting in BYOND
//! 516.1685, compiling a type's defaults also compiles its parent type's
//! defaults first.

use std::collections::HashMap;

use crate::ast::*;
use crate::objtree::{ObjectTree, TypeIndex};
use crate::{Context, DMError, Location};

/// What a var default belongs to: a type, or a single global var.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Node {
    Type(TypeIndex),
    Global(Ident),
}

struct Read {
    reader: Node,
    target: Node,
    location: Location,
    text: String,
}

/// Reports each variable-default read that lies on a cross-reference loop.
pub(crate) fn report_loops(context: &Context, tree: &ObjectTree) {
    let mut reads = Vec::new();
    for ty in tree.iter_types() {
        for (name, var) in ty.vars.iter() {
            let Some(expression) = &var.value.expression else {
                continue;
            };
            let reader = if ty.is_root() {
                Node::Global(name.clone())
            } else {
                Node::Type(ty.index())
            };
            let mut finder = Reads {
                tree,
                ty: ty.index(),
                reader,
                found: &mut reads,
            };
            finder.expression(expression);
        }
    }
    if reads.is_empty() {
        return;
    }

    let mut graph = Graph::default();
    for read in &reads {
        let (from, to) = (graph.node(&read.reader), graph.node(&read.target));
        graph.edges[from].push(to);
    }
    if !context.pre_1685_type_defaults() {
        for ty in tree.iter_types().filter(|ty| !ty.is_root()) {
            if let Some(parent) = ty.parent_type_without_root() {
                let from = graph.node(&Node::Type(ty.index()));
                let to = graph.node(&Node::Type(parent.index()));
                graph.edges[from].push(to);
            }
        }
    }

    let component = graph.strongly_connected_components();
    for read in &reads {
        if component[graph.ids[&read.reader]] == component[graph.ids[&read.target]] {
            DMError::new(
                read.location,
                format!("cross-reference loop in variable default: {}", read.text),
            )
            .register(context);
        }
    }
}

struct Reads<'a> {
    tree: &'a ObjectTree,
    ty: TypeIndex,
    reader: Node,
    found: &'a mut Vec<Read>,
}

impl Reads<'_> {
    fn expressions(&mut self, expressions: &[Expression]) {
        for expression in expressions {
            self.expression(expression);
        }
    }

    /// Arguments, where `name = value` names a key or parameter rather than
    /// reading `name`.
    fn arguments(&mut self, arguments: &[Expression]) {
        for argument in arguments {
            match argument {
                Expression::AssignOp {
                    op: AssignOp::Assign,
                    lhs,
                    rhs,
                } if matches!(lhs.as_term(), Some(Term::Ident(_))) => self.expression(rhs),
                _ => self.expression(argument),
            }
        }
    }

    fn expression(&mut self, expression: &Expression) {
        match expression {
            Expression::Base { term, follow } => {
                self.base(term, follow);
                self.term(&term.elem);
                for each in follow.iter() {
                    match &each.elem {
                        Follow::Index(_, index) => self.expression(index),
                        Follow::Call(_, _, args) => self.arguments(args),
                        _ => {},
                    }
                }
            },
            Expression::BinaryOp { lhs, rhs, .. } | Expression::AssignOp { lhs, rhs, .. } => {
                self.expression(lhs);
                self.expression(rhs);
            },
            Expression::TernaryOp { cond, if_, else_ } => {
                self.expression(cond);
                self.expression(if_);
                self.expression(else_);
            },
        }
    }

    fn base(&mut self, term: &Spanned<Term>, follow: &[Spanned<Follow>]) {
        let first = follow.first().map(|f| &f.elem);
        let target = match (&term.elem, first) {
            (Term::Ident(name), Some(Follow::Field(_, field))) if name.as_str() == "global" => {
                self.global(field).map(|g| (g, format!("global.{field}")))
            },
            (Term::GlobalIdent(name), _) => self.global(name).map(|g| (g, format!("::{name}"))),
            (Term::Ident(name), _) if !self.declared_on_type(name) => {
                self.global(name).map(|g| (g, name.to_string()))
            },
            (term, Some(Follow::StaticField(name) | Follow::ProcReference(name))) => {
                let call = if matches!(first, Some(Follow::ProcReference(_))) {
                    "()"
                } else {
                    ""
                };
                self.static_target(term)
                    .map(|(ty, path)| (Node::Type(ty), format!("{path}::{name}{call}")))
            },
            _ => None,
        };
        if let Some((target, text)) = target {
            self.found.push(Read {
                reader: self.reader.clone(),
                target,
                location: term.location,
                text,
            });
        }
    }

    fn static_target(&self, term: &Term) -> Option<(TypeIndex, String)> {
        let ty = match term {
            Term::Prefab(prefab) if prefab.vars.is_empty() => {
                let absolute = prefab
                    .path
                    .as_slice()
                    .iter()
                    .all(|(op, _)| *op == PathOp::Slash);
                if !absolute {
                    return None;
                }
                self.tree.find(&prefab.path.to_string())?.index()
            },
            Term::Ident(name) if name.as_str() == "type" && self.reads_from_type() => self.ty,
            Term::Ident(name) if name.as_str() == "parent_type" && self.reads_from_type() => {
                self.tree[self.ty].parent_type_index()?
            },
            _ => return None,
        };
        if ty.index() == 0 {
            return None;
        }
        let shown = match term {
            Term::Ident(name) => name.to_string(),
            _ => self.tree[ty].path.clone(),
        };
        Some((ty, shown))
    }

    fn reads_from_type(&self) -> bool {
        matches!(self.reader, Node::Type(_))
    }

    fn declared_on_type(&self, name: &str) -> bool {
        if !self.reads_from_type() {
            return false;
        }
        let mut at = Some(self.ty);
        while let Some(ty) = at.filter(|ty| ty.index() != 0) {
            let declared = self.tree[ty]
                .vars
                .get(name)
                .is_some_and(|var| var.declaration.is_some());
            if declared {
                return true;
            }
            at = self.tree[ty].parent_type_index();
        }
        false
    }

    fn global(&self, name: &Ident) -> Option<Node> {
        let var = self.tree.root().get().vars.get(name.as_str())?;
        let declaration = var.declaration.as_ref()?;
        (!declaration.location.is_builtins()).then(|| Node::Global(name.clone()))
    }

    fn term(&mut self, term: &Term) {
        match term {
            Term::Expr(expression) => self.expression(expression),
            Term::CatchVar(var) => {
                for size in var.sizes.iter().flatten() {
                    self.expression(size);
                }
            },
            Term::Prefab(prefab) => self.prefab(prefab),
            Term::InterpString(_, parts) => {
                for (expression, _) in parts.iter() {
                    if let Some(expression) = expression {
                        self.expression(expression);
                    }
                }
            },
            Term::Call(_, args)
            | Term::SelfCall(args)
            | Term::ParentCall(args)
            | Term::SizedList(args)
            | Term::List(args)
            | Term::Alist(args)
            | Term::GlobalCall(_, args) => self.arguments(args),
            Term::NewImplicit { args } | Term::NewMiniExpr { args, .. } => {
                if let Some(args) = args {
                    self.arguments(args);
                }
            },
            Term::NewPrefab { prefab, args } => {
                self.prefab(prefab);
                if let Some(args) = args {
                    self.arguments(args);
                }
            },
            Term::Input { args, in_list, .. } | Term::Locate { args, in_list } => {
                self.expressions(args);
                if let Some(in_list) = in_list {
                    self.expression(in_list);
                }
            },
            Term::Pick(choices) => {
                for (weight, choice) in choices.iter() {
                    if let Some(weight) = weight {
                        self.expression(weight);
                    }
                    self.expression(choice);
                }
            },
            Term::DynamicCall(call, args) => {
                self.expressions(call);
                self.arguments(args);
            },
            Term::ExternalCall {
                library,
                function,
                args,
            } => {
                if let Some(library) = library {
                    self.expression(library);
                }
                self.expression(function);
                self.arguments(args);
            },
            Term::Null
            | Term::Omitted
            | Term::Int(_)
            | Term::Float(_)
            | Term::Ident(_)
            | Term::String(_)
            | Term::Resource(_)
            | Term::As(_)
            | Term::GlobalIdent(_)
            | Term::__PROC__
            | Term::__TYPE__
            | Term::__IMPLIED_TYPE__ => {},
        }
    }

    fn prefab(&mut self, prefab: &Prefab) {
        for (_, value) in prefab.vars.iter() {
            self.expression(value);
        }
    }
}

#[derive(Default)]
struct Graph {
    ids: HashMap<Node, usize>,
    edges: Vec<Vec<usize>>,
}

impl Graph {
    fn node(&mut self, node: &Node) -> usize {
        if let Some(&id) = self.ids.get(node) {
            return id;
        }
        let id = self.edges.len();
        self.ids.insert(node.clone(), id);
        self.edges.push(Vec::new());
        id
    }

    /// Numbers each node's strongly connected component (Tarjan's
    /// algorithm, without recursion).
    fn strongly_connected_components(&self) -> Vec<usize> {
        let count = self.edges.len();
        let mut index = vec![usize::MAX; count];
        let mut low = vec![0; count];
        let mut on_stack = vec![false; count];
        let mut stack = Vec::new();
        let mut component = vec![usize::MAX; count];
        let (mut next_index, mut next_component) = (0, 0);
        for root in 0..count {
            if index[root] != usize::MAX {
                continue;
            }
            let mut work = vec![(root, 0)];
            while let Some(&mut (node, ref mut edge)) = work.last_mut() {
                if *edge == 0 && index[node] == usize::MAX {
                    index[node] = next_index;
                    low[node] = next_index;
                    next_index += 1;
                    stack.push(node);
                    on_stack[node] = true;
                }
                if let Some(&to) = self.edges[node].get(*edge) {
                    *edge += 1;
                    if index[to] == usize::MAX {
                        work.push((to, 0));
                    } else if on_stack[to] {
                        low[node] = low[node].min(index[to]);
                    }
                    continue;
                }
                work.pop();
                if let Some(&(parent, _)) = work.last() {
                    low[parent] = low[parent].min(low[node]);
                }
                if low[node] == index[node] {
                    loop {
                        let member = stack.pop().unwrap();
                        on_stack[member] = false;
                        component[member] = next_component;
                        if member == node {
                            break;
                        }
                    }
                    next_component += 1;
                }
            }
        }
        component
    }
}
