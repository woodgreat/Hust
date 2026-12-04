//! Transpiler Core Module
//! Transpiles Hust code to Rust code

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use thiserror::Error;

use crate::project::Module;

/// Transpile Error
#[derive(Error, Debug)]
pub enum TranspileError {
    #[error("File read failed: {0}")]
    FileRead(#[from] std::io::Error),

    #[error("Parse error: {0}")]
    ParseError(String),

    #[error("Transform error: {0}")]
    TransformError(String),

    #[error("Write error: {0}")]
    WriteError(String),
}

/// Transpile Options
#[derive(Debug, Clone, Default)]
pub struct TranspileOptions {
    /// Whether to preserve comments
    pub preserve_comments: bool,
    /// Whether to output debug info
    pub debug: bool,
    /// Whether to enable all plugins
    pub enable_all_plugins: bool,
    /// Module context for multi-file compilation
    pub module_context: Option<ModuleContext>,
}

/// Module context for transpilation
#[derive(Debug, Clone, Default)]
pub struct ModuleContext {
    /// Current module name
    pub current_module: String,
    /// Imported module names
    pub imports: Vec<String>,
    /// Public functions in this module (for re-export)
    pub public_functions: HashSet<String>,
}

/// LAYER 1 segment classification. The scanner is the ONLY place that
/// decides where a string literal or a comment begins and ends; rules must
/// never guess with their own regex.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentKind {
    Code,
    Str,
    LineComment,
    BlockComment,
    /// A string literal that never closed before end of file. The scanner
    /// still consumes to EOF so downstream stages stay well-defined, but the
    /// lift stage must report it as a Hust error rather than letting rustc
    /// complain about something unrelated.
    UnterminatedStr,
}

#[derive(Debug, Clone, Copy)]
pub struct Segment {
    pub kind: SegmentKind,
    /// Byte offset of the segment start in the source.
    pub start: usize,
    /// Byte offset one past the segment end.
    pub end: usize,
}

/// Transpiler
#[derive(Debug)]
pub struct Translator {
    options: TranspileOptions,
    /// r49/B27: class-typed variables visible while transforming calls
    /// (`Counter c = new Counter();` -> c is a Counter). Shared across
    /// passes because the call pass runs long after the declaration pass.
    class_vars: RefCell<HashMap<String, String>>,
    /// B28: function/method signatures collected before calls are rewritten.
    /// Maps callable name to its parameter type words, in order.
    fn_sigs: RefCell<HashMap<String, Vec<String>>>,
    /// B26: field types per class (`Class` -> field -> type word), used to spot
    /// String targets for automatic literal conversion.
    field_types: RefCell<HashMap<String, HashMap<String, String>>>,
    /// B26: element type of String[] variables, for push/assign conversion.
    array_elems: RefCell<HashMap<String, String>>,
    /// B26: `var -> (Class, field)` for field-assignment conversion.
    field_owners: RefCell<HashMap<String, (String, String)>>,
    /// B29: formal parameters of every function, keyed by a fully qualified
    /// id `Owner::fn::param` (Owner is empty for free functions). Parameters
    /// are not class_vars: they only exist inside their own body, and two
    /// functions may both name a parameter `b`.
    param_types: RefCell<HashMap<String, String>>,
    /// B47: sequence for continue placeholders. Each for-level that rewrites
    /// a `continue;` takes a fresh id, so an outer pass cannot match a marker
    /// an inner pass already produced. All markers are restored in LAYER 3.
    cont_mark_seq: std::cell::Cell<usize>,
}

impl Translator {
    /// Create new transpiler
    pub fn new(options: TranspileOptions) -> Self {
        Self {
            options,
            class_vars: RefCell::new(HashMap::new()),
            fn_sigs: RefCell::new(HashMap::new()),
            field_types: RefCell::new(HashMap::new()),
            array_elems: RefCell::new(HashMap::new()),
            field_owners: RefCell::new(HashMap::new()),
            param_types: RefCell::new(HashMap::new()),
            cont_mark_seq: std::cell::Cell::new(0),
        }
    }

    /// Default configuration
    pub fn default() -> Self {
        Self::new(TranspileOptions::default())
    }

    /// Transpile single file
    pub fn transpile_file(&self, input_path: &PathBuf) -> Result<String, TranspileError> {
        // 1. Read source file
        let source = std::fs::read_to_string(input_path)?;

        // 2. Transpile
        self.transpile(&source)
    }

    /// Transpile source code (V0.6 with class support)
    pub fn transpile(&self, source: &str) -> Result<String, TranspileError> {
        // Early scan: check if any inheritance chain exceeds Rust's default
        // recursion limit (128). If so, emit #![recursion_limit = "32767"]
        // (i16::MAX — a fixed generous ceiling; the limit is only an upper
        // bound and does not affect compile-time performance).
        let max_depth = self.compute_max_inheritance_depth(source);
        let needs_limit = max_depth > 100; // headroom below 128

        let mut output = source.to_string();

        // ============================================================
        // LAYER 1 / PREPROCESS (see develop_guide.md "three-layer")
        //   Mark and lift out anything that is NOT code: comments,
        //   string literals, macro bodies. Replace with placeholders and
        //   keep a restore table. This layer must NOT change semantics.
        //   Invariant: preprocess + restore == original, byte for byte.
        //
        //   STATUS (2026-10-21): only println! bodies are lifted so far.
        //   Comments and string literals still flow through LAYER 2,
        //   which is why rule regexes still see raw text. Closing that
        //   gap is step 1 of the four-step migration in develop_guide.md.
        // ============================================================

        // LAYER 1: strip line comments so no rule can ever match inside one.
        // Restored in LAYER 3 below. Line count is preserved.
        let mut comment_table: Vec<String> = Vec::new();
        output = self.lift_comments(&output, &mut comment_table);
        // LAYER 1 check: an unterminated string literal must fail here, in
        // Hust terms with the real line number, instead of leaking into rustc
        // as an E0765 pointing at some unrelated later line.
        Self::check_string_literals(&output)?;

        // 2026-10-17: Protect println! macro calls from ALL transformations
        // println!("...") contains strings that may match var decl patterns
        // Must protect BEFORE any transformation rules run
        // Also mark array indices inside println! for later transformation
        let mut println_macros: Vec<String> = Vec::new();
        {
            use regex::Regex;
            let re_println = Regex::new(r"println!\s*\([^;]+\)")
                .map_err(|e| TranspileError::TransformError(e.to_string()))?;
            
            let mut idx = 0;
            output = re_println.replace_all(&output, |caps: &regex::Captures| {
                let macro_call = caps[0].to_string();
                // Mark array indices inside println! for later transformation
                let marked_call = self.mark_array_indices_in_println(&macro_call);
                let placeholder = format!("__HUST_PRINTLN_{}__", idx);
                println_macros.push(marked_call);
                idx += 1;
                placeholder
            }).to_string();
        }

        // Rule 0: Initialization reminder (owner design, 2026.09.20) —
        // 非阻断浅扫描：声明后无任何写入 → 提醒"使用前要先初始化，否则
        // 语言核可能报错"。先于一切变换执行，行号对应原始文件。
        self.remind_init_before_use(&output)?;

        // Access control (owner decision 2026.09.27): fields are private by
        // default. Rust module privacy cannot enforce this inside one crate,
        // so Hust checks member access while class bodies are still intact.
        self.check_private_field_access(&output)?;

        // V0.6 transform rules (order matters!):
        // 1. Interface definitions (before class to handle implements)
        // 2. Class definitions (before functions to handle methods)
        // 3. Remove use statements
        // 4. Function definitions with visibility
        // 5-12. Other transformations...

        // ============================================================
        // LAYER 2 / TRANSLATE (see develop_guide.md "three-layer")
        //   All Rule N passes live here and ONLY here. Rules may assume
        //   the input is pure code; anything a rule needs from comments
        //   or literals must come from LAYER 1 structure info, never
        //   from re-scanning raw text.
        //
        //   Order inside this layer is load-bearing (see the V0.6
        //   ordering note above). Each rule reads the PREVIOUS rule's
        //   output, so a rule that over-matches silently starves later
        //   ones. When adding a rule, prove it on a minimal fixture first.
        // ============================================================

        // r45 (pre-Rule-1): interface-typed variable declarations must see
        // `interface` blocks (Rule 1 turns them into traits below).
        output = self.transform_interface_variable_declarations(&output)?;

        // Rule 1: Transform interface definitions to traits
        // interface Shape { public f64 area(); } -> trait Shape { fn area(&self) -> f64; }
        output = self.transform_interface_definitions(&output)?;

        // Rule 1.5: interface implementation methods must be public
        // (owner decision 2026.09.12: private method implementing a public
        // interface leaks via the trait path — fail-fast with guidance,
        // enforced here because generate_trait_impl returns String)
        self.check_interface_impl_visibility(&output)?;

        // r45 phase 2 (pre-Rule-2): interface-typed function params/returns,
        // call-site Box wrapping. Class decls must still be present.
        output = self.transform_interface_function_signatures(&output)?;

        // r45 phase 3c (pre-Rule-2): class methods with interface
        // params/returns — swap type words for self-describing placeholders
        // (`__hdyn_Iface_T1_T2`); Rule 2 transports them, decoded post-Rule-2.
        let (rewritten, _ph) = self.rewrite_class_method_interface_types(
            &output,
            &self.extract_trait_assocs(&output),
        )?;
        output = rewritten;

        // r46 teaching error (2026-09-29, wood): a class declaring more
        // than one constructor used to fall through to the language core's
        // cryptic duplicate-definition error (E0592). Reject it here with
        // guidance, while the class bodies are still Hust-shaped.
        self.reject_duplicate_ctors(&output)?;

        // Rule 2: Transform class definitions
        // class Point { i32 x; public i32 getX() { return self.x; } }
        // -> struct Point { x: i32 } impl Point { fn get_x(&self) -> i32 { self.x } }
        // First, transform inherited field access in global code (before class definitions are transformed)
        output = self.transform_inherited_field_access(&output)?;
        // Rule 4.5b MUST run while the source is still Hust-shaped: class
        // expansion rewrites `this.items = [];` into a struct initialiser
        // (`Self { items: [], .. }`), after which the author's original
        // mistake is no longer visible and rustc reports it instead.
        Self::reject_empty_array_literal(&output)?;

        output = self.transform_class_definitions(&output)?;

        // Rule 3: Remove use statements (they're handled at module level)
        output = self.remove_use_statements(&output)?;

        // Fix B13 (2026-10-10): Transform class variable assignment BEFORE function definitions
        // ClassName var = otherVar; -> let mut var: ClassName = otherVar.clone();
        // Must run before transform_function_definitions to catch assignments inside main()
        output = self.transform_class_var_assignment(&output)?;

        // B27/r49: class variables and function signatures must be known
        // before call arguments are rewritten.
        output = self.collect_call_context(&output)?;
        output = self.transform_object_arguments(&output)?;

        // B26: literals landing on a String target convert automatically.
        output = self.transform_string_targets(&output)?;
        
        // Rule 4: Function definition transform with visibility
        // public void func() -> pub fn func()
        output = self.transform_function_definitions(&output)?;

        // Rule 4.5: reject `const` on array declarations
        // Arrays are mutable by default (r6); r2's `const` applies to scalar
        // variables only. Without this guard the raw `const` survives into
        // `const let mut ...`, an illegal Rust construct with a cryptic error.
        Self::reject_const_array(&output)?;


        // Rule 4.6: reject `.to_vec()` on static arrays (all dimensions)
        // Principle (owner, 2026.09.09): a static array stays static — Hust
        // provides no automatic static->dynamic conversion; build dynamic
        // arrays with push([])/push(v) instead. Dynamic-on-dynamic calls
        // (e.g. `c[0].to_vec()` where c is `i32[][]`) are unaffected.
        Self::reject_static_to_vec(&output)?;

        // Rule 4.7: array dimensions must be literals or const names
        let const_names = Self::scan_const_dim_names(&output);
        Self::check_array_dimensions(&output, &const_names)?;

        // Rule 4.8: reject `const` without initializer (a const must have a
        // value to be a constant — `const i32 a, b;` / `const i32 a;` are
        // meaningless; use plain variables for delayed initialization)
        Self::reject_const_no_init(&output)?;

        // Rule 5: Transform multi-dimensional array declaration
        output = self.transform_multi_array_decl(&output)?;

        // Rule 6: Array declaration transform (fixed arrays)
        output = self.transform_array_declarations(&output)?;

        // Rule 7: Transform dynamic array declaration
        output = self.transform_dynamic_array_decl(&output)?;

        // r45 phase 3a: dynamic arrays of interface type (polymorphic
        // containers, dyn-only by design)
        output = self.transform_interface_array_declarations(&output)?;

        // Rule 7.5: `x.push([])` pushes an empty (nested) dynamic array —
        // how a row is created for Vec<Vec<T>> (2026.09.09)
        output = self.translate_empty_push(&output)?;

        // Rule 7.6: array literal assignment — x.f = {a, b, c}; or x[i] = {a};
        // -> x.f = [a, b, c];  (Rust: `{a,b,c}` is a block expression, not an
        // array literal; 2026.09.18, found by owner's q5). One level only —
        // nested literals ({{..},{..}}) not yet handled here.
        output = self.transform_array_literal_assign(&output)?;

        // Rule 8: Transform C-style for loops (MUST run BEFORE variable declarations)
        output = self.transform_for_loop(&output)?;

        // Rule 9: Variable declaration transform
        output = self.transform_variable_declarations(&output)?;

        // Rule 9.5: string literal assignment — x.f = "Alice"; -> .to_string()
        // (AFTER Rule 9 so declarations (`String name = "x";`) are handled
        // there first; 2026.09.18, found by owner's q5)
        output = self.translate_string_assign(&output)?;

        // Rule 10: Remove parentheses from if/while conditions
        output = self.remove_condition_parens(&output)?;

        // Rule 11.2 preparation: collect local String variable names BEFORE
        // Rule 11 rewrites declarations into Rust shape (B37). The concat
        // rule needs to know whether an operand owns a String or not.
        let mut string_vars: HashSet<String> = HashSet::new();
        self.collect_string_vars(&output, &mut string_vars);

        // Rule 11: Transform String initialization
        output = self.transform_string_init(&output)?;

        // Rule 11.2: string concatenation chains (B37). Rust only offers
        // String + &str: the head operand must own a String, the rest borrow.
        output = self.transform_string_concat(&output, &string_vars)?;
        
        // Rule 11.5: Transform string literals in function calls and returns
        // greet("World") -> greet("World".to_string())
        // return "Hi"; -> return "Hi".to_string();
        output = self.transform_string_literals_in_functions(&output)?;

        // Rule 12: Transform pass to ()
        output = self.transform_pass(&output)?;

        // r45 phase 3c (post-Rule-2): decode `__hdyn_Iface_T1_T2`
        // placeholders in impl blocks into Box<dyn ...>.
        output = self.replace_dyn_placeholders(&output)?;

        // Rule 13: Transform class instantiation
        // ClassName var; -> let mut var: ClassName = ClassName { ... };
        output = self.transform_class_instantiation(&output)?;

        // Rule 14: Transform method calls from camelCase to snake_case
        // obj.methodName() -> obj.method_name()
        output = self.transform_method_calls(&output)?;

        // Rule 15: Transform array slices
        // i32[] first5Scores = scores[0..5]; -> let first5Scores: &[i32] = &scores[0..5];
        output = self.transform_array_slices(&output)?;

        // Rule 16: Transform C-style type cast (type)expr to expr as type
        output = self.transform_type_cast(&output)?;

        // Rule 17: Normalize float literals
        // f32 x = 0; -> f32 x = 0.0;
        output = self.transform_float_literals(&output)?;

        // Rule 18: Transform array indices to use as usize
        // Rust requires usize for array indexing: scores[i] -> scores[(i) as usize]
        output = self.transform_array_indices(&output)?;

        // Rule 19: Transform enum definitions
        // enum Color { Red, Green, Blue } -> enum Color { Red, Green, Blue }
        output = self.transform_enum_definitions(&output)?;

        // Rule 21: Transform match expressions (BEFORE enum value access)
        // match c { Color.Red : ..., default : ... } -> match c { Color::Red => ..., _ => ... }
        output = self.transform_match_expressions(&output)?;

        // Rule 20: Transform enum value access (AFTER match)
        // Color.Red -> Color::Red
        output = self.transform_enum_value_access(&output)?;

        // r45 phase 2: mop up bare `new X(...)` expressions (return values,
        // call arguments) that Rule 13's declaration-form pattern misses.
        // Runs after Rule 13: declaration-form news are already `X::new`,
        // only expression-position `new` survives. Skips string literals.
        output = self.transform_bare_new_expressions(&output)?;

        // Prepend #![recursion_limit] if deep inheritance detected
        if needs_limit {
            output = format!("#![recursion_limit = \"32767\"]\n\n{}", output);
        }

        // ============================================================
        // LAYER 3 / RESTORE (see develop_guide.md "three-layer")
        //   Put back everything LAYER 1 lifted out. Restore must be
        //   idempotent, and no placeholder may survive into the output.
        // ============================================================

        // LAYER 3: put the comments back before returning.
        output = self.restore_comments(&output, &comment_table);

        // 2026-10-17: Restore println! macros from placeholders
        // Also restore marked array indices and transform them
        for (i, macro_call) in println_macros.iter().enumerate() {
            let placeholder = format!("__HUST_PRINTLN_{}__", i);
            // First restore the marked array indices to normal form
            let restored = self.restore_marked_array_indices(macro_call);
            // Then transform array indices to use as usize
            let transformed = self.transform_array_indices_in_println(&restored)?;
            output = output.replace(&placeholder, &transformed);
        }

        // LAYER 3: put back the continue markers last, once no for-loop pass
        // can reach them any more.
        output = self.restore_continue_marks(&output);

        Ok(output)
    }

    /// Transform array indices inside println! macro
    /// Converts items[i] to items[(i) as usize]
    /// Also converts this.x to self.x (Hust uses 'this', Rust uses 'self')
    fn transform_array_indices_in_println(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;
        
        let this_re = Regex::new(r"\bthis\b")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        let re = Regex::new(r"\b([a-zA-Z_][a-zA-Z0-9_]*)\[([a-zA-Z_][a-zA-Z0-9_]*)\]")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        // Rewrites apply to CODE only. The format string argument of a
        // println! is data: "this is a commit" must survive verbatim.
        let segs = Self::str_scan(source);
        let out = Self::map_code_segments(source, &segs, |code| {
            let step1 = this_re.replace_all(code, "self").to_string();
            re.replace_all(&step1, |caps: &regex::Captures| {
                let array_name = &caps[1];
                let index_name = &caps[2];
                if index_name.contains(" as usize") {
                    return caps[0].to_string();
                }
                format!("{}[({}) as usize]", array_name, index_name)
            }).to_string()
        });

        Ok(out)
    }

    /// Mark array indices inside println! macro for later transformation
    /// Converts items[i] to __HUST_ARR_MARK__items__HUST_IDX_MARK__i__HUST_END_MARK__
    /// This allows transform_array_indices to process them after println! restoration
    fn mark_array_indices_in_println(&self, macro_call: &str) -> String {
        use regex::Regex;
        
        // Match array indexing: array[index] where index is a simple variable
        // Avoid matching format string placeholders like {} or {:>5}
        let re = Regex::new(r"\b([a-zA-Z_][a-zA-Z0-9_]*)\[([a-zA-Z_][a-zA-Z0-9_]*)\]").unwrap();

        // Code segments only: a bracketed word inside the format string is
        // text, not an array access.
        let segs = Self::str_scan(macro_call);
        Self::map_code_segments(macro_call, &segs, |code| {
            re.replace_all(code, |caps: &regex::Captures| {
                let array_name = &caps[1];
                let index_name = &caps[2];
                format!(
                    "__HUST_ARR_MARK__{}__HUST_IDX_MARK__{}__HUST_END_MARK__",
                    array_name, index_name
                )
            }).to_string()
        })
    }

    /// Restore marked array indices from println! macro
    /// Converts __HUST_ARR_MARK__items__HUST_IDX_MARK__i__HUST_END_MARK__ back to items[i]
    /// Then transform_array_indices will convert to items[(i) as usize]
    fn restore_marked_array_indices(&self, source: &str) -> String {
        use regex::Regex;
        
        let re = Regex::new(
            r"__HUST_ARR_MARK__([a-zA-Z_][a-zA-Z0-9_]*)__HUST_IDX_MARK__([a-zA-Z_][a-zA-Z0-9_]*)__HUST_END_MARK__"
        ).unwrap();
        
        let result = re.replace_all(source, |caps: &regex::Captures| {
            let array_name = &caps[1];
            let index_name = &caps[2];
            format!("{}[{}]", array_name, index_name)
        });
        
        result.to_string()
    }

    /// r45 phase 2: translate expression-position `new X(args)` to
    /// `X::new(args)`. Rule 13 only claims declaration form
    /// (`X x = new X(args);`); returns and call arguments were left as bare
    /// `new` reaching rustc. String literals are skipped (quote-state scan).
    fn transform_bare_new_expressions(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;
        // `new X(`. Skip matches preceded by ':' (already-translated
        // `X::new(` forms, incl. r45's own `Box::new(X::new(...))`).
        let re = Regex::new(r"new\s+([A-Z]\w*)\s*\(")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let mut out = String::with_capacity(source.len());
        let bytes = source.as_bytes();
        let mut in_str = false;
        let mut prev = 0;
        for m in re.find_iter(source) {
            // quote-state scan from prev to m.start()
            let seg = &source.as_bytes()[prev..m.start()];
            for (k, &b) in seg.iter().enumerate() {
                if b == b'"' {
                    let mut backslashes = 0;
                    let mut j = k;
                    while j > 0 && seg[j - 1] == b'\\' {
                        backslashes += 1;
                        j -= 1;
                    }
                    if backslashes % 2 == 0 {
                        in_str = !in_str;
                    }
                }
            }
            if in_str {
                continue; // inside a string literal — leave as-is
            }
            // Skip `::new(` (already translated)
            if m.start() > 0 && bytes[m.start() - 1] == b':' {
                continue;
            }
            let caps = re.captures(&source[m.start()..]).unwrap();
            out.push_str(&source[prev..m.start()]);
            out.push_str(&format!("{}::new(", &caps[1]));
            prev = m.end();
        }
        out.push_str(&source[prev..]);
        Ok(out)
    }

    /// Compute maximum inheritance depth in source.
    /// Returns the deepest class chain length (e.g., A extends B extends C => 3).
    fn compute_max_inheritance_depth(&self, source: &str) -> usize {
        let class_table = self.extract_class_table(source);
        let mut max_depth = 0;
        
        for class_name in class_table.keys() {
            let mut depth = 1;
            let mut current = class_table.get(class_name);
            let mut visited: HashSet<String> = HashSet::new();
            visited.insert(class_name.clone());
            
            while let Some(info) = current {
                if let Some(parent) = &info.parent {
                    if !visited.insert(parent.clone()) {
                        break; // Cycle
                    }
                    depth += 1;
                    current = class_table.get(parent);
                } else {
                    break;
                }
            }
            
            if depth > max_depth {
                max_depth = depth;
            }
        }
        
        max_depth
    }

    /// Rule 0: Initialization reminder (owner design, 2026.09.20).
    /// 语言核原则：不合成默认值，要不要默认值由程序员负责。转译器只在
    /// 转译时提醒（非阻断，不改变 exit code）：声明后未见任何写入的变量，
    /// 使用前要先初始化，否则将来语言核可能报错。
    ///
    /// 刻意只做浅扫描，不做定值初始化流分析：
    /// - 允许漏报（有赋值但顺序不对等情形，过渡期由 rustc E0381/E0382
    ///   拦截，将来由语言核拦截）
    /// - 绝不误拦编译
    /// - 跨函数同名变量的写入也会使提醒静默（漏报方向，可接受）
    /// class/interface 体内被掩蔽，字段声明（如 class 里的 `i32 id;`）不
    /// 触发提醒；动态数组声明自带 Vec::new() 初始化，不参与提醒。
    fn remind_init_before_use(&self, source: &str) -> Result<(), TranspileError> {
        use regex::Regex;

        // ---- 掩蔽 class/interface 体（保留换行，行号对应原始文件）----
        let head_re = Regex::new(r"\b(?:class|interface)\s+\w+[^{;]*\{")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        let bytes = source.as_bytes();
        let mut spans: Vec<(usize, usize)> = Vec::new();
        for m in head_re.find_iter(source) {
            let mut depth = 0i32;
            let mut i = m.end() - 1; // position of '{'
            let mut end = bytes.len();
            while i < bytes.len() {
                match bytes[i] {
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            end = i + 1;
                            break;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            spans.push((m.start(), end));
        }
        let mut masked = source.to_string();
        // 从后往前替换：前面的偏移不受影响
        for (start, end) in spans.iter().rev() {
            let blank: String = source[*start..*end]
                .chars()
                .map(|c| if c == '\n' { '\n' } else { ' ' })
                .collect();
            masked.replace_range(*start..*end, &blank);
        }

        let line_of = |pos: usize| masked[..pos].matches('\n').count() + 1;

        // ---- 收集无初始化器声明（与 Rule 6/9/13 的声明形式同形）----
        let mut candidates: Vec<(usize, String)> = Vec::new();
        let scalar_re = Regex::new(
            r"\b(?:i8|i16|i32|i64|u8|u16|u32|u64|usize|f32|f64|bool|char|String)\s+([a-zA-Z_][a-zA-Z0-9_]*(?:\s*,\s*[a-zA-Z_][a-zA-Z0-9_]*)*)\s*;",
        )
        .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        let array_re = Regex::new(
            r"\b(?:i8|i16|i32|i64|u8|u16|u32|u64|f32|f64|bool)(?:\[[a-zA-Z0-9_]+\])+\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*;",
        )
        .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        let class_re = Regex::new(
            r"\b([A-Z][a-zA-Z0-9_]*)\s+([a-z_][a-zA-Z0-9_]*(?:\s*,\s*[a-z_][a-zA-Z0-9_]*)*)\s*;",
        )
        .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        for cap in scalar_re.captures_iter(&masked) {
            let line = line_of(cap.get(0).unwrap().start());
            for raw in cap[1].split(',') {
                candidates.push((line, raw.trim().to_string()));
            }
        }
        for cap in array_re.captures_iter(&masked) {
            candidates.push((line_of(cap.get(0).unwrap().start()), cap[1].to_string()));
        }
        for cap in class_re.captures_iter(&masked) {
            if self.is_primitive_type(&cap[1]) {
                continue; // String 等原始类型已由 scalar_re 覆盖
            }
            let line = line_of(cap.get(0).unwrap().start());
            for raw in cap[2].split(',') {
                candidates.push((line, raw.trim().to_string()));
            }
        }

        // ---- 对每个名字做"有无写入"浅查 ----
        let mut reminded: HashSet<String> = HashSet::new();
        for (line, name) in candidates {
            if !reminded.insert(name.clone()) {
                continue;
            }
            let write_re = Regex::new(&format!(
                r"\b{}\s*(?:=[^=]|[+\-*/]=|\+\+|--|\[[^\]]*\]\s*=[^=]|\.\s*\w+\s*=[^=])",
                regex::escape(&name)
            ))
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
            if !write_re.is_match(&masked) {
                eprintln!(
                    "[Hust Note] line {}: variable `{}` declared but not initialized - initialize before use to avoid language-core errors.",
                    line, name
                );
            }
        }
        Ok(())
    }

    /// V0.6: Transform method calls from camelCase to snake_case
    fn transform_method_calls(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        // Fix B5: .moveit() -> move semantics (remove .moveit(), keep the value)
        // Hust: Board b2 = b.moveit();  →  Rust: let b2 = b;
        let moveit_re = Regex::new(r"\.moveit\(\)")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        let source = moveit_re.replace_all(source, "").to_string();

        // Fix R1: .replaceit(idx, val) -> array element assignment with return code (clone semantics)
        // Hust: arr.replaceit(i, v);  ->  Rust: arr[(i) as usize] = v.clone(); (no return, clone semantics)
        // Hust: i32 rc = arr.replaceit(i, v);  ->  Rust: let rc: i32 = if (i as usize) < arr.len() { arr[(i) as usize] = v.clone(); 1 } else { 0 };
        
        // Pattern 1: Assignment with return code (Rust style): let mut var: type = arr.replaceit(i, v);
        let replaceit_assign_re = Regex::new(r"let\s+mut\s+(\w+)\s*:\s*(\w+)\s*=\s*(\w+)\.replaceit\(([^,]+),\s*([^;]+)\);")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        let source = replaceit_assign_re.replace_all(&source, |caps: &regex::Captures| {
            let var_name = &caps[1];
            let type_name = &caps[2];
            let array_expr = &caps[3];
            let index_expr = &caps[4].trim();
            let value_expr = &caps[5].trim();
            format!(
                "let {}: {} = if ({} as i32) >= 0 && (({}) as usize) < {}.len() {{ {}[({}) as usize] = {}.clone(); 1 }} else {{ 0 }};",
                var_name, type_name, index_expr, index_expr, array_expr, array_expr, index_expr, value_expr
            )
        }).to_string();
        
        // Pattern 2: Standalone call (no return): arr.replaceit(i, v);
        // 2026-10-17: Use marker-based layered parsing instead of complex regex
        // Phase 1: Insert markers at .replaceit( calls
        let replaceit_marker_re = Regex::new(r"(\w+)\.replaceit\(")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        
        let source = replaceit_marker_re.replace_all(&source, |caps: &regex::Captures| {
            let array_expr = &caps[1];
            format!("__REPLACEIT_START__{}__SEP__", array_expr)
        }).to_string();
        
        // Phase 2: Parse markers and extract arguments (handles nested parens)
        let source = self.parse_replaceit_markers(&source)?;
        
        // Phase 3: Generate final Rust code (already done in parse_replaceit_markers)
        
        // Pattern: .methodName( -> .method_name(
        let re = Regex::new(r"\.([a-z][a-zA-Z0-9]*)\s*\(")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let result = re.replace_all(&source, |caps: &regex::Captures| {
            // r73 (2026-10-19, owner): identifiers pass through unchanged.
            // Hust is not Rust; the author's naming style is not rewritten.
            // Rust may warn (non_snake_case) -- that is acceptable and even
            // nudges the author toward good naming.
            format!(".{}(", &caps[1])
        });

        Ok(result.to_string())
    }
    
    /// Parse __REPLACEIT_START__ markers and extract arguments with nested paren support
    /// Marker format: __REPLACEIT_START__array_expr__SEP__index_expr, value_expr)
    /// Output: array_expr[(index_expr) as usize] = value_expr.clone()
    fn parse_replaceit_markers(&self, source: &str) -> Result<String, TranspileError> {
        let mut result = String::new();
        let mut pos = 0;
        let bytes = source.as_bytes();
        let len = bytes.len();
        
        while pos < len {
            // Check for marker start
            if source[pos..].starts_with("__REPLACEIT_START__") {
                // Skip marker
                pos += "__REPLACEIT_START__".len();
                
                // Parse array expression (until __SEP__)
                let array_start = pos;
                while pos < len && !source[pos..].starts_with("__SEP__") {
                    pos += 1;
                }
                let array_expr = source[array_start..pos].trim().to_string();
                pos += "__SEP__".len(); // skip __SEP__
                
                // Parse arguments with paren matching
                let mut paren_depth = 1; // we're inside the (
                let mut index_expr = String::new();
                let mut value_expr = String::new();
                let mut in_index = true; // first arg is index
                
                while pos < len && paren_depth > 0 {
                    let c = source[pos..].chars().next().unwrap();
                    let char_len = c.len_utf8();
                    
                    match c {
                        '(' => {
                            paren_depth += 1;
                            if in_index {
                                index_expr.push(c);
                            } else {
                                value_expr.push(c);
                            }
                        }
                        ')' => {
                            paren_depth -= 1;
                            if paren_depth > 0 {
                                if in_index {
                                    index_expr.push(c);
                                } else {
                                    value_expr.push(c);
                                }
                            }
                        }
                        ',' if paren_depth == 1 && in_index => {
                            in_index = false; // switch to value
                        }
                        _ => {
                            if in_index {
                                index_expr.push(c);
                            } else {
                                value_expr.push(c);
                            }
                        }
                    }
                    pos += char_len;
                }
                
                // Generate code
                result.push_str(&format!(
                    "{}[({}) as usize] = {}.clone()",
                    array_expr,
                    index_expr.trim(),
                    value_expr.trim()
                ));
            } else {
                // Regular character
                let c = source[pos..].chars().next().unwrap();
                result.push(c);
                pos += c.len_utf8();
            }
        }
        
        Ok(result)
    }

    /// V0.9: Transform array index expressions to use as usize
    /// Rust requires usize for array indexing, but Hust uses signed types.
    /// scores[i] -> scores[(i) as usize], arr[j-1] -> arr[(j-1) as usize]
    /// Handles nested arrays: matrix[i][j] -> matrix[(i) as usize][(j) as usize]
    ///
    /// Design note (拆离法, two-phase):
    /// Phase 1 hosts are variable names:  x[i]        -> x[(i) as usize]
    /// Phase 2 hosts are ']' (prev level): ][j]       -> ][(j) as usize
    /// Phase 1 consumes the ']' that Phase 2 needs as a host, so one pass
    /// cannot reach inner levels of nested arrays. Alternating phases in a
    /// loop peels one nesting level per iteration; converges in depth passes.
    fn transform_array_indices(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        // Protect string literals from array index transformation
        // by replacing them with placeholders before transformation
        let mut string_literals: Vec<String> = Vec::new();
        let mut protected_source = source.to_string();
        
        // Match string literals: "..." (handling escaped quotes)
        let re_string = Regex::new(r#""(?:[^"\\]|\\.)*""#)
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        
        let mut idx = 0;
        let protected = re_string.replace_all(&protected_source, |caps: &regex::Captures| {
            let placeholder = format!("__HUST_STRING_{}__", idx);
            string_literals.push(caps[0].to_string());
            idx += 1;
            placeholder
        });
        protected_source = protected.to_string();

        let mut result = protected_source;

        // 2-phase peeling. Index pattern starts with [a-zA-Z_]: untransformed
        // indices begin with a letter, transformed ones with '(' — so already
        // converted levels DO NOT MATCH and their ']' stays available as the
        // host for the next inner level (otherwise each pass consumes it and
        // 3+ dimensional chains stall one level short of convergence).
        let re_var = Regex::new(r"\b([a-zA-Z_][a-zA-Z0-9_]*)\[([a-zA-Z_][^\[\]]*)\]")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        let re_bracket = Regex::new(r"\]\[([a-zA-Z_][^\[\]]*)\]")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let is_transformable = |idx: &str| -> bool {
            !idx.contains(" as usize") && !idx.contains("..") && idx.parse::<i64>().is_err()
        };

        let mut changed = true;
        let mut rounds = 0;
        // One pass peels at least one nesting level (phase 1 the chain head,
        // phase 2 the deepest unconverted level), so N dims need N-1 rounds.
        // Cap sized for 13-D stress tests + headroom.
        while changed && rounds < 32 {
            changed = false;
            rounds += 1;

            let pass1 = re_var.replace_all(&result, |caps: &regex::Captures| {
                let idx = caps[2].trim();
                if is_transformable(idx) {
                    changed = true;
                    format!("{}[({}) as usize]", &caps[1], idx)
                } else {
                    caps[0].to_string()
                }
            });
            result = pass1.to_string();

            let pass2 = re_bracket.replace_all(&result, |caps: &regex::Captures| {
                let idx = caps[1].trim();
                if is_transformable(idx) {
                    changed = true;
                    format!("][({}) as usize]", idx)
                } else {
                    caps[0].to_string()
                }
            });
            result = pass2.to_string();
        }

        // Restore string literals from placeholders
        for (i, literal) in string_literals.iter().enumerate() {
            let placeholder = format!("__HUST_STRING_{}__", i);
            result = result.replace(&placeholder, literal);
        }

        Ok(result)
    }

    /// V0.7: Transform C-style type cast (type)expr to expr as type
    /// (f32)sum -> sum as f32
    /// (i32)(a + b) -> (a + b) as i32
    /// (f32)(sum / 10) -> sum as f32 / 10 as f32 [distribute to operands for float]
    /// 
    /// 2026.09.26: 函数签名和函数体分离处理
    /// - 函数签名（fn name(...) -> type）不转换，程序员明确声明的类型
    /// - 函数体（{ ... }）转换类型，程序员可能需要类型转换
    fn transform_type_cast(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        // 1. 识别函数签名边界（fn name(...) -> type {）
        // 匹配函数签名：fn name(params) -> return_type {
        // NOTE (2026-10-19): `-> [^{]+` used to swallow semicolons and
        // newlines, so a trait declaration (`fn f(&mut self);`) could match
        // across several lines and even over the next function, producing a
        // reversed slice range (panic: "byte range starts at X but ends at Y").
        // Keep the return-type span on one line and stop at `;`.
        let sig_re = Regex::new(r"fn\s+[a-zA-Z_][a-zA-Z0-9_]*\s*\([^)]*\)\s*(?:->\s*[^;{\n]+)?\s*\{")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let mut result = String::new();
        let mut last_end = 0;

        // 2. 遍历所有函数签名，分离签名和函数体
        for m in sig_re.find_iter(source) {
            // Defensive: never slice backwards, whatever the regex did.
            if m.start() < last_end || m.end() < m.start() {
                continue;
            }
            // 添加函数签名之前的代码（不转换）
            result.push_str(&source[last_end..m.start()]);
            
            // 添加函数签名（不转换，但不包含 {）
            let sig = m.as_str();
            let sig_without_brace = sig.trim_end_matches('{').trim_end();
            result.push_str(sig_without_brace);
            result.push_str(" {"); // 添加 { 作为函数体开始
            
            // 提取函数体（从 { 之后到匹配的 }）
            let body_start = m.end(); // { 之后的位置
            let mut depth = 1;
            let mut pos = m.end();
            let bytes = source.as_bytes();
            
            while pos < bytes.len() && depth > 0 {
                match bytes[pos] {
                    b'{' => depth += 1,
                    b'}' => depth -= 1,
                    _ => {}
                }
                pos += 1;
            }
            
            if depth == 0 {
                // 找到匹配的 }，提取函数体（不包含 { 和 }）
                let body = &source[body_start..pos - 1]; // 排除最后的 }
                // 对函数体进行类型转换
                let transformed_body = self.transform_type_cast_in_body(body)?;
                result.push_str(&transformed_body);
                result.push_str("}"); // 添加 } 作为函数体结束
                last_end = pos;
            } else {
                // 未找到匹配的 }，添加剩余部分
                result.push_str(&source[body_start..]);
                last_end = source.len();
                break;
            }
        }
        
        // 添加剩余部分（不转换）
        result.push_str(&source[last_end..]);

        Ok(result)
    }
    
    /// 对函数体进行类型转换（辅助函数）
    fn transform_type_cast_in_body(&self, body: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        // Pattern 1: (f32) or (f64) wrapping an expression with operators
        // Distribute the cast to operands for floating point types
        // e.g., (f32)(sum / 10) -> sum as f32 / 10 as f32
        let re_float = Regex::new(r"\((f32|f64)\)\s*\(([^)]+)\)")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let mut result = re_float
            .replace_all(body, |caps: &regex::Captures| {
                let type_name = &caps[1];
                let expr = &caps[2];
                // Distribute cast to each operand in the expression
                // char_indices() yields BYTE offsets — using chars().enumerate()
                // here mixed char counts into byte slices and panicked on CJK
                let mut res = String::new();
                let mut depth = 0;
                let mut last_op_pos = 0;

                for (i, c) in expr.char_indices() {
                    match c {
                        '(' => {
                            depth += 1;
                        }
                        ')' => {
                            depth -= 1;
                        }
                        '+' | '-' | '*' | '/' if depth == 0 => {
                            let operand = expr[last_op_pos..i].trim();
                            if !operand.is_empty() {
                                res.push_str(operand);
                                res.push_str(&format!(" as {}", type_name));
                            }
                            res.push(c);
                            last_op_pos = i + 1; // operators are 1-byte ASCII
                        }
                        _ => {}
                    }
                }

                let last_operand = expr[last_op_pos..].trim();
                if !last_operand.is_empty() {
                    res.push_str(last_operand);
                    res.push_str(&format!(" as {}", type_name));
                }

                res
            })
            .to_string();

        // Pattern 2 (enhanced 2026.09.11): (type)operand — operand extracted
        // with paren-depth-aware scanning, so complex operands like
        // (i32)m[i].len() and (usize)(j - 1) work. Emitted as
        // `(operand) as type` (parens guard operator precedence). Replaces
        // the old tight-unit capture that choked on `m[i].len()`.
        let re_cast_head = Regex::new(
            r"\((i8|i16|i32|i64|u8|u16|u32|u64|usize|isize|f32|f64|bool|char)\)\s*",
        )
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let mut replacements: Vec<(usize, usize, String)> = Vec::new();
        for m in re_cast_head.find_iter(&result) {
            let type_name = match re_cast_head
                .captures(&result[m.start()..])
                .and_then(|c| c.get(1))
                .map(|g| g.as_str().to_string())
            {
                Some(t) => t,
                None => continue,
            };
            if let Some((operand, op_end)) = self.extract_cast_operand(&result, m.end()) {
                if !operand.is_empty() {
                    replacements.push((
                        m.start(),
                        op_end,
                        format!("({}) as {}", operand, type_name),
                    ));
                }
            }
        }
        // Replace from the end to keep earlier offsets valid
        for (start, end, rep) in replacements.into_iter().rev() {
            result = format!("{}{}{}", &result[..start], rep, &result[end..]);
        }

        Ok(result)
    }

    /// Distribute type cast to operands in an expression
    /// e.g., "sum / 10" with f32 -> "sum as f32 / 10 as f32"
    fn distribute_cast_to_operands(&self, expr: &str, type_name: &str) -> String {
        // Find operators and split the expression
        let mut result = String::new();
        let mut depth = 0;
        let mut i = 0;

        while i < expr.len() {
            let c = expr.chars().nth(i).unwrap();
            match c {
                '(' => {
                    depth += 1;
                    result.push(c);
                }
                ')' => {
                    depth -= 1;
                    result.push(c);
                }
                '+' | '-' | '*' | '/' if depth == 0 => {
                    // This is a top-level operator
                    // Insert "as type" before the operator
                    result.push_str(&format!(" as {}", type_name));
                    result.push(c);
                }
                _ => {
                    result.push(c);
                }
            }
            i += 1;
        }

        // Add cast to the last operand
        result = result.trim().to_string();
        if !result.ends_with(&format!("as {}", type_name)) {
            result.push_str(&format!(" as {}", type_name));
        }

        result
    }

    /// Extract the operand of a C-style cast `(type)operand` starting right
    /// after the `(type)`. The operand is a unary expression: prefix unary
    /// operators (- ! ~), identifiers/literals, and postfix chains
    /// (`.method()`, `[index]`, parenthesized groups). Terminates at
    /// depth-0 binary operators, `,`, `;`, or an unbalanced closing bracket.
    /// String literals are skipped intact. (2026.09.11, r27 enhancement)
    fn extract_cast_operand(&self, source: &str, start: usize) -> Option<(String, usize)> {
        let bytes = source.as_bytes();
        let mut pos = start;
        let mut depth_paren = 0i32;
        let mut depth_brack = 0i32;
        let mut in_string = false;
        // Marks where a complete operand unit has ended — used to tell a
        // depth-0 binary `-` (terminate) from a prefix unary `-` (continue).
        let mut operand_end = start;

        while pos < bytes.len() {
            let c = bytes[pos] as char;
            if in_string {
                if c == '\\' {
                    pos += 2;
                    continue;
                }
                if c == '"' {
                    in_string = false;
                }
                pos += 1;
                continue;
            }
            match c {
                '"' => {
                    in_string = true;
                    pos += 1;
                }
                '(' => {
                    depth_paren += 1;
                    pos += 1;
                }
                ')' => {
                    if depth_paren == 0 && depth_brack == 0 {
                        break; // unbalanced: belongs to an outer construct
                    }
                    depth_paren -= 1;
                    pos += 1;
                    if depth_paren == 0 && depth_brack == 0 {
                        operand_end = pos; // a full parenthesized group done
                    }
                }
                '[' => {
                    depth_brack += 1;
                    pos += 1;
                }
                ']' => {
                    if depth_brack == 0 && depth_paren == 0 {
                        break;
                    }
                    depth_brack -= 1;
                    pos += 1;
                    if depth_paren == 0 && depth_brack == 0 {
                        operand_end = pos;
                    }
                }
                ',' | ';' => {
                    if depth_paren == 0 && depth_brack == 0 {
                        break;
                    }
                    pos += 1;
                }
                '+' | '*' | '/' | '%' | '<' | '>' | '=' | '&' | '|' | '^' => {
                    if depth_paren == 0 && depth_brack == 0 {
                        break; // depth-0 binary operator: operand ends here
                    }
                    pos += 1;
                }
                '-' | '!' | '~' => {
                    if depth_paren == 0 && depth_brack == 0 && operand_end > start {
                        break; // binary minus/not after an operand: terminate
                    }
                    // prefix unary at operand start: part of the operand
                    pos += 1;
                }
                _ => {
                    pos += 1;
                    operand_end = pos;
                }
            }
        }

        if pos == start {
            return None; // nothing captured
        }
        Some((source[start..pos].trim_end().to_string(), pos))
    }

    /// V0.7: Normalize float literals
    /// f32 x = 0; -> f32 x = 0.0;
    /// Handles: f32/f64 types assigned integer values
    fn transform_float_literals(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        // Match: f32 or f64 variable assignments where the value is an integer
        // Pattern: : f32 = integer or : f64 = integer
        let re = Regex::new(r":\s*(f32|f64)\s*=\s*(\d+)\s*;")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let result = re.replace_all(source, |caps: &regex::Captures| {
            let type_name = &caps[1];
            let value = &caps[2];
            format!(": {} = {}.0;", type_name, value)
        });

        Ok(result.to_string())
    }

    /// V0.4: Transform array slices
    /// i32[] front = arr[0..3]; -> let front: &[i32] = &arr[0..3];
    fn transform_array_slices(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;
        
        // Fix 2026-10-11: Match both Hust form and Rust form
        // Pattern 1: Hust form: i32[] var_name = array[start..end];
        let re_hust = Regex::new(r"\b(i8|i16|i32|i64|u8|u16|u32|u64|f32|f64|bool)\[\]\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*=\s*([a-zA-Z_][a-zA-Z0-9_]*)\[(\d+)\.\.(\d+)\];").unwrap();
        
        // Pattern 2: Rust form: let mut var: Vec<type> = array[start..end];
        let re_rust = Regex::new(r"let\s+mut\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*:\s*Vec<(i8|i16|i32|i64|u8|u16|u32|u64|f32|f64|bool)>\s*=\s*([a-zA-Z_][a-zA-Z0-9_]*)\[(\d+)\.\.(\d+)\];").unwrap();
        
        let mut result = source.to_string();
        
        // Apply Hust form transformation
        result = re_hust.replace_all(&result, |caps: &regex::Captures| {
            let type_name = &caps[1];
            let var_name = &caps[2];
            let array_name = &caps[3];
            let start = &caps[4];
            let end = &caps[5];
            
            format!(
                "let mut {}: Vec<{}> = {}[{}..{}].to_vec();",
                var_name, type_name, array_name, start, end
            )
        }).to_string();
        
        // Apply Rust form transformation
        result = re_rust.replace_all(&result, |caps: &regex::Captures| {
            let var_name = &caps[1];
            let type_name = &caps[2];
            let array_name = &caps[3];
            let start = &caps[4];
            let end = &caps[5];
            
            format!(
                "let mut {}: Vec<{}> = {}[{}..{}].to_vec();",
                var_name, type_name, array_name, start, end
            )
        }).to_string();
        
        Ok(result)
    }

    /// V0.6: Transform class instantiation
    /// ClassName var; -> let mut var: ClassName = ClassName::default();
    /// ClassName var = new ClassName(args); -> let mut var: ClassName = ClassName::new(args);
    /// Outer.Inner var; -> let mut var: Outer_Inner = Outer_Inner::default();  (nested class)
    ///
    /// (owner design, 2026.09.20: 语言核不合成默认值，要不要默认值由程序员
    /// 负责。此处 ::default() 仅为转译器过渡期的后端兼容措施 —— Rust 不允许
    /// 对未初始化绑定逐字段赋值(E0381)，无默认值则逐字段写法无法编译。将来
    /// 语言核不承诺默认值：声明后无任何写入时转译器会提醒（见
    /// remind_init_before_use），提醒先行，报错留给语言核。)
    /// Fix B13 (2026-10-10): Transform class variable assignment
    /// ClassName var = otherVar; -> let mut var: ClassName = otherVar.clone();
    /// Must run BEFORE transform_function_definitions to catch assignments inside main()
    /// B27/r49: collect class-typed variables and callable signatures so the
    /// call-argument pass can decide where a `.clone()` is required.
    /// Rewrite a string concatenation chain into Rust's `String + &str` form.
    ///
    /// Rust only implements `Add<&str> for String`, so a chain is valid only
    /// when the FIRST operand owns a String and every later operand borrows.
    /// Hust hides that from the author; this rule supplies the right shape:
    ///
    ///   chain head : literal      -> append .to_string()
    ///                String var   -> unchanged
    ///   later      : literal      -> unchanged (stays &str)
    ///                String var   -> prefix with &
    ///
    /// Splitting happens on '+' found in CODE segments only, so a plus sign
    /// inside a string literal is content, not an operator.
    fn transform_string_concat(
        &self,
        source: &str,
        string_vars: &HashSet<String>,
    ) -> Result<String, TranspileError> {
        // Work on the WHOLE source, line by line. Splitting on segments first
        // would cut a chain like  "w" + a  in half, because the '+' sits
        // between a string segment and a code segment. The scanner is still
        // the authority: for every '+' we ask whether it is inside a string.
        let segs = Self::str_scan(source);
        let mut out = String::with_capacity(source.len());
        let mut line_start = 0usize;

        for line in source.split_inclusive('\n') {
            let body = line.strip_suffix('\n').unwrap_or(line);
            let has_newline = line.ends_with('\n');
            let rewritten = self.rewrite_concat_line(body, line_start, &segs, string_vars);
            out.push_str(&rewritten);
            if has_newline {
                out.push('\n');
            }
            line_start += line.len();
        }

        Ok(out)
    }

    /// Rewrite one line if it is a String assignment containing a '+'.
    fn rewrite_concat_line(&self, line: &str, base: usize, segs: &[Segment], string_vars: &HashSet<String>) -> String {
        if !line.contains('+') || !line.contains("String") {
            return line.to_string();
        }

        // Split "prefix = expr;" so only the right-hand side is rewritten.
        let Some(eq) = line.find('=') else {
            return line.to_string();
        };
        // Keep the whitespace that follows '=' so the rebuilt line keeps
        // its original spacing (`String =a` looked wrong and is easy to avoid).
        let after_eq = eq + 1;
        let ws_end = line[after_eq..]
            .find(|c: char| !c.is_whitespace())
            .map(|p| after_eq + p)
            .unwrap_or(after_eq);
        let (prefix, rest) = line.split_at(ws_end);
        let (expr, tail) = match rest.find(';') {
            Some(p) => (&rest[..p], &rest[p..]),
            None => (rest, ""),
        };

        // Split the expression on '+' at nesting depth 0. Quotes inside the
        // expression were already excluded by the caller (code segments only),
        // but keep a simple depth counter for parentheses.
        // Split on '+' only where the '+' is CODE. `base` is the byte offset
        // of this line in the whole source, so offset_in_string can answer.
        let mut parts: Vec<String> = Vec::new();
        let mut cur = String::new();
        let mut depth = 0i32;
        let expr_off = base + (expr.as_ptr() as usize - line.as_ptr() as usize);
        for (i, ch) in expr.char_indices() {
            match ch {
                '(' | '[' => {
                    depth += 1;
                    cur.push(ch);
                }
                ')' | ']' => {
                    depth -= 1;
                    cur.push(ch);
                }
                '+' if depth == 0 && !Self::offset_in_string(segs, expr_off + i) => {
                    parts.push(cur.trim().to_string());
                    cur.clear();
                }
                _ => cur.push(ch),
            }
        }
        let last_part = cur.trim().to_string();
        if last_part.is_empty() {
            return line.to_string();
        }
        parts.push(last_part);

        if parts.len() < 2 {
            return line.to_string();
        }

        let mut rebuilt = String::new();
        for (idx, part) in parts.iter().enumerate() {
            if idx > 0 {
                rebuilt.push_str(" + ");
            }
            // Strip a trailing .to_string() that an earlier rule may have
            // appended: this rule decides conversions itself, and a leftover
            // suffix would hide the operand from string_vars lookup (B37).
            let clean = part.trim_end_matches(".to_string()").trim();
            let is_literal = clean.starts_with('"');
            let is_var = string_vars.contains(clean);
            if idx == 0 {
                if is_literal {
                    rebuilt.push_str(clean);
                    rebuilt.push_str(".to_string()");
                } else if is_var {
                    // Rust's String + &str consumes the left-hand String, so
                    // a variable head would be moved. Clone it: Hust authors
                    // mean "concatenate", not "consume", and the same
                    // variable is often used again on the next line.
                    rebuilt.push_str(clean);
                    rebuilt.push_str(".clone()");
                } else {
                    rebuilt.push_str(clean);
                }
            } else if is_var {
                rebuilt.push('&');
                rebuilt.push_str(clean);
            } else {
                rebuilt.push_str(clean);
            }
        }

        format!("{}{}{}", prefix, rebuilt, tail)
    }

    /// Record the names of locally declared `String` variables.
    ///
    /// The concat rule needs to know whether an operand is a String variable
    /// (then it needs `&`) or a literal (then it stays a bare `&str`). Local
    /// types were not tracked anywhere before; this is that record.
    ///
    /// Matches both Hust shape `String name` and Rust shape `name: String`,
    /// and deliberately ignores `String[]` arrays.
    fn collect_string_vars(&self, source: &str, out: &mut HashSet<String>) {
        use regex::Regex;
        let hust_decl = Regex::new(
            r"(?m)^\s*(?:const\s+)?String\s+([a-z_][A-Za-z0-9_]*)\s*[=;]"
        ).unwrap();
        for caps in hust_decl.captures_iter(source) {
            // A bare type word: `String[] x` does not match, as intended.
            out.insert(caps[1].to_string());
        }
        // Safety net: if a pass already rewrote declarations to Rust shape,
        // pick those up too rather than silently collecting nothing.
        let rust_decl = Regex::new(
            r"(?m)^\s*let\s+mut\s+([a-z_][A-Za-z0-9_]*)\s*:\s*String\s*="
        ).unwrap();
        for caps in rust_decl.captures_iter(source) {
            out.insert(caps[1].to_string());
        }
    }

    fn collect_call_context(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        // B26: field types per class, used to know when a literal lands on a
        // String target (field assignment / constructor argument).
        // Accept both shapes: Rust `struct X { f: T }` and Hust `class X { T f; }`.
        let class_hdr_re = Regex::new(r"(?:(?:pub\s+)?struct\s+|class\s+)([A-Z]\w*)\s*\{")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        let field_re = Regex::new(r"(?m)^\s*(?:pub\s+)?([a-z_]\w*)\s*:\s*([A-Za-z_]\w*)")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        let hust_field_re = Regex::new(r"(?m)^\s*(?:public\s+)?([A-Z]\w*)\[?\]?\s+([a-z_]\w*)\s*;")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        {
            // Merge instead of clear: transpile() runs once per module and a
            // class declared in an earlier module must stay visible.
            let mut ft = self.field_types.borrow_mut();
            ft.clear();
        }
        for caps in class_hdr_re.captures_iter(source) {
            let cls = caps[1].to_string();
            let Some(open) = caps.get(0).map(|m| m.end()) else { continue; };
            let bytes = source.as_bytes();
            let mut depth = 1i32;
            let mut idx = open;
            while idx < bytes.len() {
                match bytes[idx] as char {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                idx += 1;
            }
            if depth != 0 || idx >= bytes.len() {
                continue;
            }
            let body = &source[open..idx];
            // only the field block: stop at the first nested brace
            let head_len = body.find('{').unwrap_or(body.len());
            let head = &body[..head_len];
            for fcaps in field_re.captures_iter(head) {
                self.field_types
                    .borrow_mut()
                    .entry(cls.clone())
                    .or_insert_with(HashMap::new)
                    .insert(fcaps[1].to_string(), fcaps[2].to_string());
            }
            for fcaps in hust_field_re.captures_iter(head) {
                self.field_types
                    .borrow_mut()
                    .entry(cls.clone())
                    .or_insert_with(HashMap::new)
                    .insert(fcaps[2].to_string(), fcaps[1].to_string());
            }
        }


        let decl_re = Regex::new(
            r"\b([A-Z]\w*)[ \t]+([a-z_][a-zA-Z0-9_]*)[ \t]*=[ \t]*(?:new\s+)?([a-zA-Z_][a-zA-Z0-9_]*)"
        )
        .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        {
            let mut cv = self.class_vars.borrow_mut();
            cv.clear();
            for caps in decl_re.captures_iter(source) {
                cv.insert(caps[2].to_string(), caps[1].to_string());
            }
        }

        // B29: formal parameters are class values inside their own body.
        // Hust form at this stage: `Board generate(Board b, i32 color)`.
        // Only the argument list is scanned, so struct fields and local
        // declarations cannot leak in.
        // B29: accept both the source signature (`i32 f(Type a)`) and the
        // Rust form (`pub fn f(&mut self, a: Type) -> R`).
        let sig_scan_re = Regex::new(r"(?:\bfn\s+[a-zA-Z_]\w*\s*|\b[A-Za-z_]\w*\s+[a-zA-Z_]\w*\s*)\(([^)]*)\)")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        // Two shapes reach this pass: Hust source (`Board b`) for modules that
        // contain no class definition, and already-converted Rust
        // (`b: Board`) for the rest. Both are collected.
        let param_hust_re = Regex::new(r"([A-Z]\w*)\s+([a-z_][a-zA-Z0-9_]*)")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        let param_rust_re = Regex::new(r"(?:mut\s+)?([a-z_][a-zA-Z0-9_]*)\s*:\s*&?(?:mut\s+)?([A-Z]\w*)")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        // B29: register every formal parameter under a scoped id
        // `Owner::fn::param`, so two functions may both use `b` without
        // colliding, and a parameter never leaks into another body.
        let fn_owner_scan = Regex::new(r"impl\s+(?:[A-Za-z_][A-Za-z0-9_]*\s+for\s+)?([A-Z]\w*)\s*\{")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        let mut owner_spans: Vec<(String, usize, usize)> = Vec::new();
        {
            let bytes = source.as_bytes();
            for caps in fn_owner_scan.captures_iter(source) {
                let cls = caps[1].to_string();
                let Some(whole) = caps.get(0) else { continue };
                let start = whole.start();
                let mut depth = 0i32;
                let mut idx = whole.end() - 1;
                while idx < bytes.len() {
                    match bytes[idx] as char {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    idx += 1;
                }
                owner_spans.push((cls, start, idx));
            }
        }
        let fn_name_re = Regex::new(r"(?:fn\s+|([A-Za-z_]\w*)\s+|)([a-zA-Z_]\w*)\s*\(")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        let _ = fn_name_re;
        {
            let mut pt = self.param_types.borrow_mut();
            for caps in sig_scan_re.captures_iter(source) {
                let args = &caps[1];
                let at = caps.get(0).map(|m| m.start()).unwrap_or(0);
                let owner = owner_spans
                    .iter()
                    .find(|(_, s0, e0)| at >= *s0 && at <= *e0)
                    .map(|(c, _, _)| c.clone())
                    .unwrap_or_default();
                let head = &source[at..caps.get(0).map(|m| m.end()).unwrap_or(at)];
                let fname = head
                    .split('(')
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .last()
                    .unwrap_or("")
                    .to_string();
                for pcaps in param_hust_re.captures_iter(args) {
                    let key = format!("{}::{}::{}", owner, fname, &pcaps[2]);
                    pt.insert(key, pcaps[1].to_string());
                }
                for pcaps in param_rust_re.captures_iter(args) {
                    let key = format!("{}::{}::{}", owner, fname, &pcaps[1]);
                    pt.insert(key, pcaps[2].to_string());
                }
            }
        }

        // B26: String[] variables -> element type, for push/assign conversion.
        let arr_re = Regex::new(r"\b([A-Za-z_]\w*)\[\]\s+([a-z_][a-zA-Z0-9_]*)")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        {
            let mut ae = self.array_elems.borrow_mut();
            ae.clear();
            for caps in arr_re.captures_iter(source) {
                ae.insert(caps[2].to_string(), caps[1].to_string());
            }
        }

        // B26: instances that are already built classes, for field assignment.
        {
            let mut fo = self.field_owners.borrow_mut();
            fo.clear();
            let cv = self.class_vars.borrow();
            for (var, cls) in cv.iter() {
                fo.insert(var.clone(), (cls.clone(), String::new()));
            }
        }

        let sig_re = Regex::new(
            r"(?:\bfn\s+|\b(?:public\s+|private\s+)?[A-Za-z_]\w*\s+)([a-zA-Z_]\w*)\s*\(([^)]*)\)"
        )
        .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        // B29: method names collide across classes (`Board::get` vs `Tactics::get`),
        // so every signature inside an `impl` block is keyed as `Class::name`.
        // Free functions keep their bare name. Lookup prefers `Class::name` and
        // falls back to the bare name.
        let impl_scan_re = Regex::new(r"impl\s+(?:[A-Za-z_][A-Za-z0-9_]*\s+for\s+)?([A-Z]\w*)\s*\{")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        let mut impl_ranges: Vec<(String, usize, usize)> = Vec::new();
        {
            let bytes = source.as_bytes();
            for caps in impl_scan_re.captures_iter(source) {
                let cls = caps[1].to_string();
                let Some(whole) = caps.get(0) else { continue };
                let start = whole.start();
                let mut depth = 0i32;
                let mut idx = whole.end() - 1;
                while idx < bytes.len() {
                    match bytes[idx] as char {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    idx += 1;
                }
                impl_ranges.push((cls, start, idx));
            }
        }
        {
            let mut sigs = self.fn_sigs.borrow_mut();
            // B29: function signatures are module-global knowledge, so the table
            // accumulates across modules instead of being reset per file.
            // (class_vars stays per-module: those are local variables.)
            for caps in sig_re.captures_iter(source) {
                let bare = caps[1].to_string();
                let owner = caps
                    .get(0)
                    .and_then(|m| {
                        let at = m.start();
                        impl_ranges
                            .iter()
                            .find(|(_, s0, e0)| at >= *s0 && at <= *e0)
                            .map(|(c, _, _)| c.clone())
                    });
                let name = match owner {
                    Some(c) => format!("{}::{}", c, bare),
                    None => bare.clone(),
                };
                if matches!(name.as_str(), "if" | "while" | "for" | "match" | "return" | "impl") {
                    continue;
                }
                let mut tys: Vec<String> = Vec::new();
                let mut ok = true;
                for piece in caps[2].split(',') {
                    let p = piece.trim();
                    if p.is_empty() {
                        continue;
                    }
                    let first = match p.split_whitespace().next() {
                        Some(v) => v.to_string(),
                        None => {
                            ok = false;
                            break;
                        }
                    };
                    let first = first
                        .trim_start_matches("&mut ")
                        .trim_start_matches("&")
                        .trim_start_matches("mut ")
                        .to_string();
                    // B29: two parameter shapes reach this pass.
                    //   source / half-converted: `mut b: Board`  (name first)
                    //   source original:         `Board b`       (type first)
                    // For the `name: Type` shape the type follows the colon, so
                    // the first word is the name and must be dropped.
                    let first = if let Some(colon) = p.find(':') {
                        let ty = p[colon + 1..].trim();
                        let ty = ty
                            .trim_start_matches("&mut ")
                            .trim_start_matches("&")
                            .trim_start_matches("mut ")
                            .trim();
                        ty.split(|c: char| c == ',' || c.is_whitespace())
                            .next()
                            .unwrap_or("")
                            .to_string()
                    } else {
                        first
                    };
                    // B29: the receiver is not a call argument. Skipping it here
                    // keeps the arity of a method signature equal to the number of
                    // arguments written at call sites (`t.score_of(b, x)`).
                    // B29: `&mut self` splits into `&mut` + `self`, so the
                    // leftover prefix words must be dropped rather than
                    // recorded as a parameter type. `mut` alone is never a
                    // type in Hust, so treating it as a receiver fragment is
                    // safe and keeps arity equal to the call site.
                    if matches!(first.as_str(), "self" | "&self" | "mut" | "&mut" | "") {
                        continue;
                    }
                    tys.push(first);
                }
                if ok {
                    if name.contains("generate") || name.contains("score_of") {
                    }
                    if !tys.is_empty() {
                        sigs.insert(name.clone(), tys.clone());
                    }
                    // Zero-argument functions are real signatures too, and an
                    // empty parameter list must still be recorded so call sites
                    // can be checked for arity.
                    sigs.entry(name.clone()).or_insert_with(Vec::new);
                }
            }
        }
        Ok(source.to_string())
    }

    /// B27/r49: class arguments are by-value; clone them so the caller keeps
    /// its own variable usable after the call.
    /// B26: a literal landing on a String target becomes String automatically.
    /// Targets: String[] push/assign, function args, class method args,
    /// constructor args, field assignment right-hand side.
    /// B28: in a readonly method the receiver is `&self`, so returning a
    /// non-Copy field must clone it (`return self.name;` -> `...clone()`).
    /// B28: locate the original class body so field types can be parsed.
    fn find_class_body<'a>(source: &'a str, class_name: &str) -> Option<&'a str> {
        use regex::Regex;
        let pat = format!(r"(?m)(?:public\s+)?class\s+{}\b[^{{]*\{{", regex::escape(class_name));
        let re = Regex::new(&pat).ok()?;
        let m = re.find(source)?;
        let start = m.end();
        let bytes = source.as_bytes();
        let mut depth = 1i32;
        let mut idx = start;
        while idx < bytes.len() {
            match bytes[idx] as char {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(&source[start..idx]);
                    }
                }
                _ => {}
            }
            idx += 1;
        }
        None
    }

    /// B28: these fields are returned by value from &self methods, so the
    /// caller must receive a copy (String and class fields are not Copy).
    fn clone_returned_fields(&self, body: &str, own_fields: &[(String, String)]) -> String {
        use regex::Regex;

        let ret_re = match Regex::new(r"return\s+(?:self|this)\.([a-zA-Z_]\w*)\s*;") {
            Ok(r) => r,
            Err(_) => return body.to_string(),
        };

        let cloned: Vec<String> = own_fields
            .iter()
            .filter(|(_, t)| {
                t == "String" || t.chars().next().map(|c| c.is_uppercase()).unwrap_or(false)
            })
            .map(|(f, _)| f.clone())
            .collect();

        ret_re
            .replace_all(body, |caps: &regex::Captures| {
                let fld = caps[1].to_string();
                if cloned.contains(&fld) {
                    // keep the Hust keyword here; the self-reference pass
                    // rewrites `this.` to `self.` later in the pipeline.
                    format!("return this.{}.clone();", fld)
                } else {
                    caps[0].to_string()
                }
            })
            .to_string()
    }



    fn transform_string_targets(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        let array_elems = self.array_elems.borrow();
        let field_types = self.field_types.borrow();
        let class_vars = self.class_vars.borrow();
        let fn_sigs = self.fn_sigs.borrow();
        let mut out = source.to_string();

        // 1. String[] push / add
        let push_re = Regex::new(r#"([a-z_]\w*)\s*\.\s*(push|add)\s*\(\s*("(?:[^"\\]|\\.)*")\s*\)"#)
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        out = push_re
            .replace_all(&out, |caps: &regex::Captures| {
                let var = &caps[1];
                let is_str = array_elems.get(var).map(|t| t == "String").unwrap_or(false);
                if is_str {
                    format!("{}.{}({}.to_string())", var, &caps[2], &caps[3])
                } else {
                    caps[0].to_string()
                }
            })
            .to_string();

        // 2. String[] element assignment: names[0] = "Bob";
        let idx_re = Regex::new(r#"([a-zA-Z_]\w*)\s*(\[[^\]]*\])\s*=\s*("(?:[^"\\]|\\.)*")"#)
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        out = idx_re
            .replace_all(&out, |caps: &regex::Captures| {
                let var = &caps[1];
                let is_str = array_elems.get(var).map(|t| t == "String").unwrap_or(false);
                if is_str {
                    format!("{}{} = {}.to_string()", var, &caps[2], &caps[3])
                } else {
                    caps[0].to_string()
                }
            })
            .to_string();

        // 3. Field assignment on a known instance: it.name = "x";
        let field_re = Regex::new(r#"([a-z_]\w*)\s*\.\s*([a-z_]\w*)\s*=\s*("(?:[^"\\]|\\.)*")"#)
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        out = field_re
            .replace_all(&out, |caps: &regex::Captures| {
                let var = &caps[1];
                let fld = &caps[2];
                let lit = &caps[3];
                let cls = class_vars.get(var);
                let is_str = match cls {
                    Some(c) => field_types
                        .get(c)
                        .and_then(|m| m.get(fld))
                        .map(|t| t == "String")
                        .unwrap_or(false),
                    None => false,
                };
                if is_str {
                    format!("{}.{} = {}.to_string()", var, fld, lit)
                } else {
                    caps[0].to_string()
                }
            })
            .to_string();

        // 4. Function / method / constructor arguments whose target type is String.
        //    Method calls are matched by name as well; the signature table is
        //    keyed by plain name, which is enough for String detection.
        let call_re = Regex::new(r#"\b([a-zA-Z_]\w*)\s*\("#)
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let mut result = String::with_capacity(out.len());
        let mut last = 0usize;
        for caps in call_re.captures_iter(&out) {
            let name = caps[1].to_string();
            if matches!(
                name.as_str(),
                "if" | "while" | "for" | "match" | "return" | "println" | "print"
                    | "format" | "vec" | "panic" | "Some" | "Ok" | "Err" | "new"
            ) {
                continue;
            }
            let Some(expected) = fn_sigs.get(&name) else { continue; };
            let Some(m0) = caps.get(0) else { continue; };
            let open_end = m0.end();
            let bytes = out.as_bytes();
            let mut depth = 1i32;
            let mut idx = open_end;
            while idx < bytes.len() {
                match bytes[idx] as char {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 { break; }
                    }
                    _ => {}
                }
                idx += 1;
            }
            if depth != 0 || idx >= bytes.len() { continue; }
            let raw_args = &out[open_end..idx];
            let mut pieces: Vec<String> = Vec::new();
            let mut cur = String::new();
            let mut d = 0i32;
            for ch in raw_args.chars() {
                match ch {
                    '(' | '[' | '{' => { d += 1; cur.push(ch); }
                    ')' | ']' | '}' => { d -= 1; cur.push(ch); }
                    ',' if d == 0 => { pieces.push(cur.clone()); cur.clear(); }
                    _ => cur.push(ch),
                }
            }
            if !cur.trim().is_empty() || !pieces.is_empty() {
                pieces.push(cur);
            }
            if pieces.is_empty() || pieces.len() != expected.len() {
                continue;
            }
            let mut changed = false;
            for (pos, piece) in pieces.iter_mut().enumerate() {
                let want = expected.get(pos).map(|t| t == "String").unwrap_or(false);
                if !want { continue; }
                let t = piece.trim();
                if !t.starts_with('"') || !t.ends_with('"') || t.len() < 2 { continue; }
                if let Some(close) = t.rfind('"') {
                    let tail = &t[close + 1..];
                    if tail.contains("to_string") { continue; }
                }
                *piece = format!(" {}.to_string()", t);
                changed = true;
            }
            if changed {
                result.push_str(&out[last..open_end]);
                result.push_str(&pieces.join(","));
                last = idx;
            }
        }
        result.push_str(&out[last..]);
        Ok(result)
    }

    fn transform_object_arguments(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        let fn_sigs = self.fn_sigs.borrow();
        let class_vars = self.class_vars.borrow();
        // B29: `class_vars` only holds local declarations; a module whose
        // calls pass formal parameters has none, yet still needs rewriting
        // (param_types covers those). Only bail out when there is no
        // signature knowledge at all.
        if fn_sigs.is_empty() && self.param_types.borrow().is_empty() {
            return Ok(source.to_string());
        }

        let ident_re = Regex::new(r"^[a-z_][a-zA-Z0-9_]*$")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        let call_re = Regex::new(r"\b([a-zA-Z_]\w*)\s*\(")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        // B29: `self.method(` needs the enclosing impl to resolve a signature.
        // Ranges are computed once; ownership stays in this function.
        let impl_owner_re = Regex::new(r"impl\s+(?:[A-Za-z_][A-Za-z0-9_]*\s+for\s+)?([A-Z]\w*)\s*\{")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        let mut impl_spans: Vec<(String, usize, usize)> = Vec::new();
        {
            let bytes = source.as_bytes();
            for caps in impl_owner_re.captures_iter(source) {
                let cls = caps[1].to_string();
                let Some(whole) = caps.get(0) else { continue };
                let start = whole.start();
                let mut depth = 0i32;
                let mut idx = whole.end() - 1;
                while idx < bytes.len() {
                    match bytes[idx] as char {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    idx += 1;
                }
                impl_spans.push((cls, start, idx));
            }
        }

        // B29: function body spans, so a call can be attributed to the
        // function that encloses it (needed for scoped parameter lookups).
        // B29: modules without a class definition never run the class pass, so
        // their functions are still in source form (`Board put(Board b, ...)`);
        // modules with classes are already Rust (`pub fn put(...)`).
        let fn_span_re = Regex::new(r"(?:\bfn\s+|\b(?:public\s+|private\s+|readonly\s+)*[A-Za-z_]\w*\s+)([a-zA-Z_]\w*)\s*\(")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        let mut fn_spans: Vec<(String, usize, usize)> = Vec::new();
        {
            let bytes = source.as_bytes();
            for caps in fn_span_re.captures_iter(source) {
                let fname = caps[1].to_string();
                if matches!(fname.as_str(), "if" | "while" | "for" | "match" | "return" | "impl") {
                    continue;
                }
                let start = caps.get(0).map(|m| m.start()).unwrap_or(0);
                // skip the parameter list, then find the opening brace
                let mut idx = caps.get(0).map(|m| m.end()).unwrap_or(0);
                while idx < bytes.len() && bytes[idx] as char != '{' {
                    idx += 1;
                }
                if idx >= bytes.len() {
                    continue;
                }
                let mut depth = 0i32;
                let mut end = idx;
                while end < bytes.len() {
                    match bytes[end] as char {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    end += 1;
                }
                fn_spans.push((fname, start, end));
            }
        }

        let mut out = String::with_capacity(source.len());
        let mut last = 0usize;
        for caps in call_re.captures_iter(source) {
            let name = caps[1].to_string();
            let call_at = caps.get(0).map(|m| m.start()).unwrap_or(0);
            let current_impl: Option<String> = impl_spans
                .iter()
                .find(|(_, s0, e0)| call_at >= *s0 && call_at <= *e0)
                .map(|(c, _, _)| c.clone());

            // B29: the enclosing function name, needed for the scoped
            // `Owner::fn::param` lookup of parameter types.
            // B29: find the function whose body contains this call. Scanning
            // back for `(` is wrong (it finds the callee's own paren) and can
            // also land inside a multi-byte character; walk the recorded fn
            // definitions instead and test containment.
            let current_fn: Option<String> = fn_spans
                .iter()
                .find(|(_, s0, e0)| call_at >= *s0 && call_at <= *e0)
                .map(|(n, _, _)| n.clone());
            if matches!(
                name.as_str(),
                "if" | "while" | "for" | "match" | "return" | "println" | "print"
                    | "format" | "vec" | "panic" | "Box" | "Vec" | "Some" | "Ok" | "Err"
            ) {
                continue;
            }
            // B29: resolve the call to the right signature. `t.generate(` and
            // `self.score_of(` are methods, so the receiver type decides which
            // `Class::name` entry applies; a bare name is the fallback for free
            // functions and for receivers whose type is unknown.
            let receiver_cls = {
                let at = caps.get(0).map(|m| m.start()).unwrap_or(0);
                let mut safe_at = at;
                while safe_at > 0 && !source.is_char_boundary(safe_at) {
                    safe_at -= 1;
                }
                let head = &source[..safe_at];
                let trimmed = head.trim_end();
                if let Some(dot) = trimmed.rfind('.') {
                    let before = &trimmed[..dot];
                    // B30: rfind returns a char index, not a byte index.
                    // Slicing with it panics when the text before the call
                    // contains multi-byte chars (Chinese comments/names).
                    let start = before
                        .char_indices()
                        .rev()
                        .find(|(_, ch)| !(ch.is_alphanumeric() || *ch == '_'))
                        .map(|(i, ch)| i + ch.len_utf8())
                        .unwrap_or(0);
                    let recv = &before[start..];
                    if recv == "self" {
                        current_impl.clone()
                    } else {
                        class_vars.get(recv).cloned()
                    }
                } else {
                    None
                }
            };
            let lookup = match &receiver_cls {
                Some(cls) => fn_sigs
                    .get(&format!("{}::{}", cls, name))
                    .or_else(|| fn_sigs.get(&name)),
                None => fn_sigs.get(&name),
            };
            let Some(expected) = lookup else {
                continue;
            };
            let expected = expected.clone();
            let open_end = match caps.get(0) {
                Some(m) => m.end(),
                None => continue,
            };
            let bytes = source.as_bytes();
            let mut depth = 1i32;
            let mut idx = open_end;
            while idx < bytes.len() {
                match bytes[idx] as char {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                idx += 1;
            }
            if depth != 0 || idx >= bytes.len() {
                continue;
            }
            let args_start = open_end;
            let args_end = idx;
            let raw_args = &source[args_start..args_end];
            let mut pieces: Vec<String> = Vec::new();
            let mut cur = String::new();
            let mut d = 0i32;
            for ch in raw_args.chars() {
                match ch {
                    '(' | '[' | '{' => {
                        d += 1;
                        cur.push(ch);
                    }
                    ')' | ']' | '}' => {
                        d -= 1;
                        cur.push(ch);
                    }
                    ',' if d == 0 => {
                        pieces.push(cur.clone());
                        cur.clear();
                    }
                    _ => cur.push(ch),
                }
            }
            if !cur.trim().is_empty() || !pieces.is_empty() {
                pieces.push(cur);
            }
            if pieces.is_empty() || pieces.len() != expected.len() {
                continue;
            }
            let mut changed = false;
            for (pos, piece) in pieces.iter_mut().enumerate() {
                let arg_trim = piece.trim().to_string();
                let want_class = expected
                    .get(pos)
                    .and_then(|t| t.chars().next())
                    .map(|c| c.is_uppercase())
                    .unwrap_or(false);
                if !want_class || !ident_re.is_match(&arg_trim) {
                    continue;
                }
                // B29: an argument may be a local class variable (class_vars)
                // or a formal parameter of the enclosing function
                // (param_types, keyed `Owner::fn::param`).
                let param_key = format!(
                    "{}::{}::{}",
                    current_impl.clone().unwrap_or_default(),
                    current_fn.clone().unwrap_or_default(),
                    arg_trim
                );
                let is_class_arg = class_vars.contains_key(&arg_trim)
                    || matches!(self.param_types.borrow().get(&param_key), Some(t) if t.chars().next().map(|c| c.is_uppercase()).unwrap_or(false));
                if !is_class_arg {
                    if arg_trim == "b" {
                    }
                    continue;
                }
                *piece = format!(" {}.clone()", arg_trim);
                changed = true;
            }
            if changed {
                out.push_str(&source[last..args_start]);
                out.push_str(&pieces.join(","));
                last = args_end;
            }
        }
        out.push_str(&source[last..]);
        if out != source {
        } else {
        }
        Ok(out)
    }

    fn transform_class_var_assignment(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;
        
        // Pattern: ClassName var = otherVar;  (assignment from same-type variable)
        // Transform to: let mut var: ClassName = otherVar.clone();  (B5: default clone)
        // Hust: Board b2 = b1;  →  Rust: let mut b2: Board = b1.clone();
        // B39: the right-hand side may be a plain variable (b1) or an
        // indexed element of a dynamic array (gm.groups[i]). Rust cannot
        // move a value out of an index, so both forms need .clone() -
        // matching Hust's default copy semantics (B5/B29).
        let re_assign = Regex::new(
            r"\b([A-Z][a-zA-Z0-9_]*)\s+([a-z_][a-zA-Z0-9_]*)\s*=\s*([a-z_][a-zA-Z0-9_]*(?:\.[a-z_][a-zA-Z0-9_]*)*(?:\s*\[[^\]]+\])?)\s*;"
        )
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        
        let result = re_assign
            .replace_all(source, |caps: &regex::Captures| {
                let var_type = &caps[1];
                let var_name = &caps[2];
                let src_var = &caps[3];
                
                // Generate clone for B5 default clone semantics
                format!("let mut {}: {} = {}.clone();", var_name, var_type, src_var)
            })
            .to_string();
        
        Ok(result)
    }
    
    fn transform_class_instantiation(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        // Pattern 1: ClassName var = new ClassName(args);
        // Transform to: let mut var: ClassName = ClassName::new(args);
        // Supports nested classes: Outer.Inner var = new Outer.Inner(args);
        let re_new = Regex::new(r"\b([A-Z][a-zA-Z0-9_]*(?:\.[A-Z][a-zA-Z0-9_]*)*)\s+([a-z_][a-zA-Z0-9_]*)\s*=\s*new\s+([A-Z][a-zA-Z0-9_]*(?:\.[A-Z][a-zA-Z0-9_]*)*)\s*\(([^)]*)\)\s*;")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        // String-literal args need .to_string() at the CALL site too —
        // the call-site counterpart of the ctor-body conversion. Found by
        // implicit_ctor_test (2026-09-29, wood: "先修第一个已知缺口"):
        // `new Greeter("wood")` otherwise reaches rustc as &str vs String
        // (E0308).
        let convert_call_args = |args: &str| -> String {
            self.convert_string_literal_args(args)
        };

        let mut result = re_new
            .replace_all(source, |caps: &regex::Captures| {
                let var_type = &caps[1];
                let var_name = &caps[2];
                let class_name = &caps[3];
                let args = convert_call_args(&caps[4]);
                
                // Check if types match
                if var_type != class_name {
                    // Type mismatch - keep as-is for now
                    return caps[0].to_string();
                }
                
                // Convert nested class name to Rust format: Outer.Inner -> Outer_Inner
                let rust_type = var_type.replace('.', "_");
                
                format!("let mut {}: {} = {}::new({});", var_name, rust_type, rust_type, args)
            })
            .to_string();

        // Pattern 3 (Fix B13, 2026-10-10): ClassName var = otherVar;  (assignment from same-type variable)
        // Transform to: let mut var: ClassName = otherVar.clone();  (B5: default clone)
        // Hust: Board b2 = b1;  →  Rust: let mut b2: Board = b1.clone();
        let re_assign = Regex::new(r"\b([A-Z][a-zA-Z0-9_]*)\s+([a-z_][a-zA-Z0-9_]*)\s*=\s*([a-z_][a-zA-Z0-9_]*)\s*;")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        
        result = re_assign
            .replace_all(&result, |caps: &regex::Captures| {
                let var_type = &caps[1];
                let var_name = &caps[2];
                let src_var = &caps[3];
                
                // Debug: print when Pattern 3 matches
                eprintln!("[B13 Debug] Pattern 3 matched: {} {} = {};", var_type, var_name, src_var);
                
                // Generate clone for B5 default clone semantics
                format!("let mut {}: {} = {}.clone();", var_name, var_type, src_var)
            })
            .to_string();
        
        // Pattern 2: ClassName var;  /  ClassName a, b, c;  (comma list,
        // 2026.09.09 — same shape as scalar no-init declarations)
        // Supports nested classes: Outer.Inner var;
        let re = Regex::new(r"\b([A-Z][a-zA-Z0-9_]*(?:\.[A-Z][a-zA-Z0-9_]*)*)\s+([a-z_][a-zA-Z0-9_]*(?:\s*,\s*[a-z_][a-zA-Z0-9_]*)*)\s*;")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        result = re
            .replace_all(&result, |caps: &regex::Captures| {
                let class_name = &caps[1];
                let var_names: Vec<&str> = caps[2]
                    .split(',')
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .collect();

                // Check if it looks like a class name (starts with uppercase)
                // and not a primitive type
                if self.is_primitive_type(class_name) {
                    // Keep as-is for primitive types (comma list per var)
                    let vars = var_names
                        .iter()
                        .map(|v| format!("{} {};", class_name, v))
                        .collect::<Vec<_>>()
                        .join("\n");
                    return vars;
                }

                // Transform to Rust struct instantiation with default values
                // For now, use Default::default() - requires #[derive(Default, Clone)]
                // Convert nested class name to Rust format: Outer.Inner -> Outer_Inner
                let rust_type = class_name.replace('.', "_");
                var_names
                    .iter()
                    .map(|v| format!("let mut {}: {} = {}::default();", v, rust_type, rust_type))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .to_string();

        Ok(result)
    }

    /// Convert string-literal args to owned Strings (.to_string()).
    /// Splits on top-level commas only (quote- and bracket-aware, so a
    /// comma inside a literal or a nested call does not split). Shared by
    /// the new-call site and the super() call site (2026-09-29).
    fn convert_string_literal_args(&self, args: &str) -> String {
        let mut parts: Vec<String> = Vec::new();
        let mut depth = 0i32;
        let mut in_str = false;
        let mut escaped = false;
        let mut cur = String::new();
        for ch in args.chars() {
            if in_str {
                cur.push(ch);
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_str = false;
                }
            } else {
                match ch {
                    '"' => { in_str = true; cur.push(ch); }
                    '(' | '[' | '{' => { depth += 1; cur.push(ch); }
                    ')' | ']' | '}' => { depth -= 1; cur.push(ch); }
                    ',' if depth == 0 => { parts.push(std::mem::take(&mut cur)); }
                    _ => cur.push(ch),
                }
            }
        }
        let last = cur.trim();
        if !last.is_empty() || !parts.is_empty() {
            parts.push(cur);
        }
        parts
            .iter()
            .map(|p| {
                let t = p.trim();
                if t.starts_with('"') && t.ends_with('"') && t.len() >= 2 {
                    format!("{}.to_string()", t)
                } else {
                    t.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Transform inherited field access in global code
    /// obj.field -> obj.ParentChain.field (for fields inherited from parent classes)
    fn transform_inherited_field_access(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;
        
        // Build class table from source
        let class_table = self.extract_class_table(source);
        
        // For each class, build field path map
        let mut all_field_maps: std::collections::HashMap<String, std::collections::HashMap<String, String>> = std::collections::HashMap::new();
        for class_name in class_table.keys() {
            let field_map = self.build_field_path_map(class_name, &class_table, source);
            if !field_map.is_empty() {
                all_field_maps.insert(class_name.clone(), field_map);
            }
        }
        
        // If no inheritance, return early
        if all_field_maps.is_empty() {
            return Ok(source.to_string());
        }
        
        let mut result = source.to_string();
        
        // For each class with inherited fields, transform obj.field -> obj.ParentChain.field
        // We need to find variable declarations of these types and transform their field accesses
        for (class_name, field_map) in &all_field_maps {
            // Find variable declarations in Hust source: ClassName var = new ClassName(...)
            // or ClassName var;
            let var_decl_re = Regex::new(&format!(
                r"{}\s+([a-z_][a-zA-Z0-9_]*)\s*=\s*new\s+{}",
                regex::escape(class_name),
                regex::escape(class_name)
            ));
            
            if let Ok(re) = var_decl_re {
                let result_clone = result.clone();
                let captures: Vec<_> = re.captures_iter(&result_clone).collect();
                for caps in captures {
                    let var_name = caps[1].to_string();
                    
                    // Transform var.field -> var.ParentChain.field for each inherited field
                    for (field, path) in field_map {
                        let pattern = format!(r"\b{}\.{}", regex::escape(&var_name), regex::escape(field));
                        if let Ok(field_re) = Regex::new(&pattern) {
                            let replacement = format!("{}.{}", var_name, path);
                            // Add .field at the end
                            let replacement = format!("{}.{}", replacement, field);
                            result = field_re.replace_all(&result, replacement.as_str()).to_string();
                        }
                    }
                }
            }
        }
        
        Ok(result)
    }
    
    /// Check if a type name is a primitive type
    /// Check if a name is a built-in primitive type
    fn is_primitive_type(&self, type_name: &str) -> bool {
        matches!(
            type_name,
            "i8" | "i16"
                | "i32"
                | "i64"
                | "u8"
                | "u16"
                | "u32"
                | "u64"
                | "usize"
                | "f32"
                | "f64"
                | "bool"
                | "char"
                | "String"
                | "void"
        )
    }
    
    /// Check if a name is a reserved keyword (cannot be used as variable name)
    fn is_reserved_keyword(&self, name: &str) -> bool {
        matches!(
            name,
            "if" | "else" | "for" | "while" | "loop" | "return" | "break" | "continue"
            | "class" | "interface" | "shape" | "implements" | "extends"
            | "use" | "mod" | "pub" | "public" | "private" | "mut" | "let" 
            | "const" | "static" | "fn" | "new" | "self" | "this" | "super"
        )
    }
    
    /// Check if a name is a user-defined type (class, interface, alias)
    /// This requires parsing the source to collect type names
    fn is_user_defined_type(&self, name: &str, source: &str) -> bool {
        use regex::Regex;
        
        // Check class definitions
        let class_re = Regex::new(&format!(r"\bclass\s+{}", regex::escape(name))).unwrap();
        if class_re.is_match(source) {
            return true;
        }
        
        // Check interface definitions
        let iface_re = Regex::new(&format!(r"\binterface\s+{}", regex::escape(name))).unwrap();
        if iface_re.is_match(source) {
            return true;
        }
        
        // Check type aliases: type Name = ...;
        let alias_re = Regex::new(&format!(r"\btype\s+{}\s*=", regex::escape(name))).unwrap();
        if alias_re.is_match(source) {
            return true;
        }
        
        false
    }
    
    /// Check if a name is a type (builtin, reserved, or user-defined)
    /// Used to distinguish types from variable names in shape interfaces
    fn is_type_name(&self, name: &str, source: &str) -> bool {
        self.is_primitive_type(name) 
            || self.is_reserved_keyword(name)
            || self.is_user_defined_type(name, source)
    }

    /// V0.5: Remove use statements (handled at module level)
    /// Apply a rewrite only to Code segments; string literals and comments
    /// pass through untouched. This is the "ask the scanner, don't guess"
    /// pattern: rules that rewrite identifiers call this instead of running
    /// a regex over the whole text.
    fn map_code_segments<F>(source: &str, segs: &[Segment], mut f: F) -> String
    where
        F: FnMut(&str) -> String,
    {
        let mut out = String::with_capacity(source.len());
        for seg in segs {
            let slice = &source[seg.start..seg.end];
            if seg.kind == SegmentKind::Code {
                out.push_str(&f(slice));
            } else {
                out.push_str(slice);
            }
        }
        out
    }

    /// True when byte offset `at` falls inside a string literal segment.
    /// Rules that rewrite identifiers (this -> self, camelCase -> snake_case,
    /// keyword scans) must skip matches inside strings: an ordinary sentence
    /// like "this is a commit" is data, not code.
    fn offset_in_string(segs: &[Segment], at: usize) -> bool {
        segs.iter()
            .any(|s| s.kind == SegmentKind::Str && at >= s.start && at < s.end)
    }

    /// LAYER 1 core: classify the source into Code / Str / LineComment /
    /// BlockComment segments. Stream form (owner decision 2026-10-21) so the
    /// split can be asserted directly in tests.
    ///
    /// C-style rules:
    ///   in code    : '"' opens a string, '//' opens a line comment,
    ///                '/*' opens a block comment
    ///   in string  : backslash escapes the next char, '"' closes; '//' and
    ///                '/*' are plain content
    ///   text inside comments and strings is preserved verbatim; the scanner
    ///   only reports boundaries.
    fn str_scan(source: &str) -> Vec<Segment> {
        let bytes = source.as_bytes();
        let len = bytes.len();
        let mut segs: Vec<Segment> = Vec::new();
        let mut i = 0usize;
        let mut code_start = 0usize;

        macro_rules! flush_code {
            ($at:expr) => {
                if $at > code_start {
                    segs.push(Segment { kind: SegmentKind::Code, start: code_start, end: $at });
                }
            };
        }

        while i < len {
            let c = bytes[i];

            if c == b'"' {
                flush_code!(i);
                let start = i;
                let mut j = i + 1;
                let mut escaped = false;
                // `closed` is a fact recorded during the scan, not inferred
                // afterwards from the last character. Inferring from the
                // trailing byte misjudges the case where the file simply
                // ends on a quote-like byte.
                let mut closed = false;
                while j < len {
                    let d = bytes[j];
                    if escaped {
                        escaped = false;
                    } else if d == b'\\' {
                        escaped = true;
                    } else if d == b'"' {
                        j += 1;
                        closed = true;
                        break;
                    }
                    j += 1;
                }
                let kind = if closed {
                    SegmentKind::Str
                } else {
                    SegmentKind::UnterminatedStr
                };
                segs.push(Segment { kind, start, end: j.min(len) });
                i = j;
                code_start = i;
                continue;
            }

            if c == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
                flush_code!(i);
                let start = i;
                let mut j = i;
                while j < len && bytes[j] != b'\n' {
                    j += 1;
                }
                segs.push(Segment { kind: SegmentKind::LineComment, start, end: j });
                i = j;
                code_start = i;
                continue;
            }

            if c == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                flush_code!(i);
                let start = i;
                let mut j = i + 2;
                let mut closed = false;
                while j + 1 < len {
                    if bytes[j] == b'*' && bytes[j + 1] == b'/' {
                        j += 2;
                        closed = true;
                        break;
                    }
                    j += 1;
                }
                if !closed {
                    j = len;
                }
                segs.push(Segment { kind: SegmentKind::BlockComment, start, end: j.min(len) });
                i = j;
                code_start = i;
                continue;
            }

            i += 1;
        }

        flush_code!(len);
        segs
    }
    /// LAYER 1 check: report unterminated string literals in Hust terms.
    /// Does not rewrite anything - this stage only reports what the scanner
    /// saw, so ordinary source keeps flowing untouched.
    /// LAYER 1 check: report unterminated string literals in Hust terms.
    /// Read-only: this stage reports what the scanner saw and never rewrites
    /// source, so the ordinary path stays untouched.
    ///
    /// The report is a RANGE, not a single line (owner decision 2026-10-21).
    /// The scanner cannot know which quote the author meant to close, so a
    /// one-line pointer is often wrong; a short window plus a likely cause is
    /// enough for a human or an AI to find it, without dumping the file.
    fn check_string_literals(source: &str) -> Result<(), TranspileError> {
        let segs = Self::str_scan(source);

        // 1. A closed literal that spans lines: Hust strings stay on one
        //    line unless the break is escaped with a trailing backslash.
        //    This catches the common case below, where the missing quote on
        //    line 2 silently eats the first quote of line 3.
        for seg in &segs {
            if seg.kind != SegmentKind::Str {
                continue;
            }
            let lit = &source[seg.start..seg.end];
            let mut escaped = false;
            let mut bad_break = None;
            for (idx, ch) in lit.char_indices() {
                if escaped {
                    escaped = false;
                    continue;
                }
                if ch == '\\' {
                    escaped = true;
                } else if ch == '\n' {
                    bad_break = Some(idx);
                    break;
                }
            }
            let Some(rel) = bad_break else {
                continue;
            };
            let break_at = seg.start + rel;
            let start_line = source[..seg.start].matches("\n").count() + 1;
            let break_line = source[..break_at].matches("\n").count() + 1;
            let mut msg = String::new();
            msg.push_str("syntax error: string literal cannot span multiple lines\n");
            msg.push_str(&format!("near lines {}-{}:\n", start_line, break_line));
            msg.push_str(&Self::line_snippet(source, start_line, 3));
            msg.push_str(&format!("likely cause: the quote on line {} was not closed before the end of that line,\n", start_line));
            msg.push_str("so the next quote in the file was taken as its closing quote.\n");
            msg.push_str("to continue a long string onto the next line, end that line with a backslash");
            return Err(TranspileError::TransformError(msg));
        }

        // 2. A literal still open at end of file: report the swallow range.
        for seg in &segs {
            if seg.kind != SegmentKind::UnterminatedStr {
                continue;
            }
            let start_line = source[..seg.start].matches("\n").count() + 1;
            let end_line = source[..seg.end.min(source.len())].matches("\n").count() + 1;
            let total = end_line.saturating_sub(start_line) + 1;
            let mut msg = String::new();
            msg.push_str("syntax error: unterminated string literal\n");
            msg.push_str(&format!("near lines {}-{} ({} line(s) swallowed as string content):\n", start_line, end_line, total));
            msg.push_str(&Self::line_snippet(source, start_line, 3));
            msg.push_str("likely cause: the string is still open when the file ends: no closing quote was found.\n");
            msg.push_str("to continue a long string onto the next line, end that line with a backslash");
            return Err(TranspileError::TransformError(msg));
        }

        Ok(())
    }

    /// Grab `count` source lines starting at `first` (1-based), for error
    /// messages. Kept short on purpose: enough to orient, not enough to bury
    /// the message.
    fn line_snippet(source: &str, first: usize, count: usize) -> String {
        let mut out = String::new();
        for (idx, line) in source.lines().enumerate() {
            let no = idx + 1;
            if no < first || no >= first + count {
                continue;
            }
            out.push_str(&format!("  {:>4} | {}\n", no, line));
        }
        out
    }

    /// LAYER 1: replace every string literal with __HUST_STR_N__ and keep the
    /// original text in `table`. The scan is delegated to str_scan, so rules
    /// can never disagree about where a string starts.
    fn str_lift(&self, source: &str, table: &mut Vec<String>) -> Result<String, TranspileError> {
        let segs = Self::str_scan(source);
        let mut out = String::with_capacity(source.len());
        let mut last = 0usize;
        for seg in &segs {
            if seg.kind == SegmentKind::UnterminatedStr {
                let line_no = source[..seg.start].matches('\n').count() + 1;
                let line_txt = source.lines().nth(line_no - 1).unwrap_or("").trim();
                return Err(TranspileError::TransformError(format!(
                    "syntax error: string literal opened on line {} is never closed\n\
                     line {}: {}\n\
                     a string literal must end with a quote on the same line \
                     (use a backslash at end of line to continue onto the next line)",
                    line_no, line_no, line_txt
                )));
            }
            if seg.kind != SegmentKind::Str {
                continue;
            }
            let literal = &source[seg.start..seg.end];
            // Multi-line literals are not supported. Refuse loudly instead of
            // silently swallowing newlines, which would shift line numbers.
            if literal.contains('\n') {
                return Err(TranspileError::TransformError(
                    "multi-line string literals are not supported: a string literal must open and close on the same line".to_string(),
                ));
            }
            out.push_str(&source[last..seg.start]);
            let idx = table.len();
            table.push(literal.to_string());
            out.push_str(&format!("__HUST_STR_{}__", idx));
            last = seg.end;
        }
        out.push_str(&source[last..]);
        Ok(out)
    }

    /// LAYER 3: put the string literals back.
    fn str_restore(&self, source: &str, table: &[String]) -> String {
        let mut out = source.to_string();
        for (idx, literal) in table.iter().enumerate() {
            let placeholder = format!("__HUST_STR_{}__", idx);
            out = out.replace(&placeholder, literal);
        }
        out
    }

    /// LAYER 1 helper: lift line comments out of the code stream.
    ///
    /// Every comment (minus the newline) becomes a placeholder
    /// `__HUST_COMMENT_N__` on the same line, so line numbers stay stable
    /// for error messages and the Rule 0 reminder.
    ///
    /// Why this exists (2026-10-21, B31): rule regexes used to run over raw
    /// text, so a comment containing something that looks like a declaration
    /// ("... The empty_count == 0") was matched AS a declaration and, because
    /// the pattern allows newlines, swallowed the real declaration on a later
    /// line. Stripping comments in LAYER 1 removes that whole class of bug.
    ///
    /// String literals are NOT lifted yet; that is the next step. Until then
    /// a `//` preceded by an odd number of quotes is treated as string
    /// content and left alone (conservative: never strips too much).
    fn lift_comments(&self, source: &str, table: &mut Vec<String>) -> String {
        // Delegates boundary detection to str_scan: ONE scanner decides where
        // strings and comments start and end. Comments are replaced by
        // placeholders; strings are copied through untouched here (str_lift
        // handles them separately).
        let segs = Self::str_scan(source);
        let mut out = String::with_capacity(source.len());
        let mut last = 0usize;
        for seg in &segs {
            match seg.kind {
                SegmentKind::LineComment | SegmentKind::BlockComment => {
                    out.push_str(&source[last..seg.start]);
                    let idx = table.len();
                    table.push(source[seg.start..seg.end].to_string());
                    out.push_str(&format!("__HUST_COMMENT_{}__", idx));
                    last = seg.end;
                }
                _ => {}
            }
        }
        out.push_str(&source[last..]);
        out
    }

    /// LAYER 3 helper: put the comments back.
    fn restore_comments(&self, source: &str, table: &[String]) -> String {
        let mut out = source.to_string();
        for (idx, comment) in table.iter().enumerate() {
            let placeholder = format!("__HUST_COMMENT_{}__", idx);
            out = out.replace(&placeholder, comment);
        }
        out
    }

    fn remove_use_statements(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        // Match: use module_name;
        let re = Regex::new(r"(?m)^\s*use\s+[a-zA-Z_][a-zA-Z0-9_]*\s*;")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let result = re.replace_all(source, "");

        Ok(result.to_string())
    }

    /// 2026.10.04: Generate Rust use statements from RUST system namespace imports
    /// Parses use statements, collects RUST imports, and generates corresponding Rust use statements
    fn generate_rust_use_statements(&self, source: &str) -> Result<String, TranspileError> {
        use crate::namespace::NamespaceRegistry;
        use crate::rust_mappings;

        let mut registry = NamespaceRegistry::new();
        let (uses, _remaining) = registry.parse_use_statements(source, "temp.hust");

        // Debug: print all parsed use statements
        // Check for invalid system namespaces (e.g., RUST.UNKNOWN.SOMETHING)
        // These start with RUST. or HUST. but are not in the mapping table
        for use_stmt in &uses {
            if let Some(ref ns) = use_stmt.namespace {
                if (ns.starts_with("RUST.") || ns.starts_with("HUST.")) && !rust_mappings::is_rust_namespace(ns) {
                    let available = rust_mappings::get_supported_namespaces();
                    return Err(TranspileError::TransformError(format!(
                        "unrecognized system namespace: `{}`\n\n\
                         Supported system namespaces:\n{}\n\n\
                         Examples:\n\
                         - use RUST.STD.IO-*;\n\
                         - use RUST.STD.COLLECTIONS-*;\n\
                         - use HUST.MATH;\n\n\
                         Note: System namespaces use `.` as internal separator (e.g., RUST.STD.IO).",
                        ns, available.join(", ")
                    )));
                }
            }
        }

        let mut rust_statements = Vec::new();

        if let Some(imports) = registry.rust_imports.get("temp.hust") {
            for import in imports {
                match rust_mappings::get_rust_use(&import.hust_path, &import.item) {
                    Some(stmt) => rust_statements.push(stmt),
                    None => {
                        // Teaching error: unrecognized use path (10-04挂账②)
                        // Provide helpful guidance instead of letting rustc fail cryptically
                        let available = rust_mappings::get_supported_namespaces();
                        return Err(TranspileError::TransformError(format!(
                            "unrecognized use path: `{}` (item: `{}`)\n\n\
                             Supported system namespaces:\n{}\n\n\
                             Examples:\n\
                             - use RUST.STD.IO-*;\n\
                             - use RUST.STD.COLLECTIONS-*;\n\
                             - use HUST.MATH;\n\n\
                             For user-defined namespaces, ensure the namespace exists and the module/class is public.",
                            import.hust_path, import.item, available.join(", ")
                        )));
                    }
                }
            }
        }

        Ok(rust_statements.join("\n"))
    }

    /// Generate Rust use statements from parsed registry (2026.10.06 A方案)
    /// This is called AFTER parse_use_statements, using the parsed rust_imports
    fn generate_rust_use_statements_from_registry(
        &self,
        registry: &crate::namespace::NamespaceRegistry,
        file_path: &str,
    ) -> Result<String, TranspileError> {
        use crate::rust_mappings;

        let mut rust_statements = Vec::new();

        if let Some(imports) = registry.rust_imports.get(file_path) {
            for import in imports {
                match rust_mappings::get_rust_use(&import.hust_path, &import.item) {
                    Some(stmt) => rust_statements.push(stmt),
                    None => {
                        // Teaching error: unrecognized use path (10-04挂账②)
                        let available = rust_mappings::get_supported_namespaces();
                        return Err(TranspileError::TransformError(format!(
                            "unrecognized use path: `{}` (item: `{}`)\n\n\
                             Supported system namespaces:\n{}\n\n\
                             Examples:\n\
                             - use RUST.STD.IO-*;\n\
                             - use RUST.STD.COLLECTIONS-*;\n\
                             - use HUST.MATH;\n\n\
                             For user-defined namespaces, ensure the namespace exists and the module/class is public.",
                            import.hust_path, import.item, available.join(", ")
                        )));
                    }
                }
            }
        }

        Ok(rust_statements.join("\n"))
    }

    /// r46 teaching error (2026-09-29 wood decision; implemented 2026-10-03):
    /// a class declaring more than one constructor used to fall through to
    /// the language core's cryptic duplicate-definition error (E0592).
    /// Reject it here with guidance, while the class bodies are still
    /// Hust-shaped. Constructors are methods whose name matches the class.
    fn reject_duplicate_ctors(&self, source: &str) -> Result<(), TranspileError> {
        use regex::Regex;

        // Same header pattern as extract_class_table (top-level classes).
        let header_re = Regex::new(
            r"(?m)^\s*(?:public\s+)?class\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*(?:extends\s+\w+)?\s*(?:implements\s+[\w,\s]+)?\s*\{"
        )
        .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        for caps in header_re.captures_iter(source) {
            let class_name = &caps[1];
            let methods = self.extract_class_methods_by_name(class_name, source);
            let ctor_count = methods.iter().filter(|m| m.name == *class_name).count();
            if ctor_count > 1 {
                return Err(TranspileError::TransformError(format!(
                    "class `{}` declares {} constructors (r46: Hust does not support overloading). \
                     A class supports exactly one constructor; for alternate entry points, \
                     use static factory methods instead.",
                    class_name, ctor_count
                )));
            }
        }
        Ok(())
    }

    /// Reject `const` applied to array declarations (r6/r18, 2026.09.09).
    /// Arrays are mutable by default; r2's `const` covers scalar variables
    /// only. Catches both `const i32[2] a = ...` and the C-style
    /// `const i32 a[2] = ...`, failing fast with guidance instead of
    /// emitting the illegal `const let mut ...`.
    /// Reject an explicit empty dynamic-array literal written by the author.
    ///
    /// Hust rule (owner, 2026-10-21): a dynamic array declared as
    /// `Type[] name;` is ALREADY empty — there is no initialisation step and
    /// `= []` is not Hust syntax at all. Reject it here so the author gets a
    /// Hust error instead of a rustc type mismatch about `[_; 0]`.
    ///
    /// `.push([])` is legal and stays untouched: it pushes an empty nested
    /// array, which is how a row is created for Vec<Vec<T>>.
    fn reject_empty_array_literal(source: &str) -> Result<(), TranspileError> {
        use regex::Regex;
        // Assignment or declaration whose entire right-hand side is [].
        let re = Regex::new(r"(?:=|\s\s)\s*\[\]\s*;")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let Some(m) = re.find(source) else {
            return Ok(());
        };

        // .push([]); is a nested-array push, not an initialisation.
        let head = &source[..m.start()];
        if head.trim_end().ends_with(".push(") {
            return Ok(());
        }

        let line_no = source[..m.start()].matches('\n').count() + 1;
        let line_txt = source.lines().nth(line_no - 1).unwrap_or("").trim();

        return Err(TranspileError::TransformError(format!(
            "syntax error: a dynamic array is empty when declared\n\
             line {}: {}\n\
             `Type[] name;` already gives you an empty dynamic array in Hust - \
             there is no initialisation step and `[]` is not Hust syntax.\n\
             build it with push instead:\n\
                 name.push(item);\n\
             if you truly need a starting value, assign one element, not an \
             empty literal",
            line_no, line_txt
        )));
    }

    fn reject_const_array(source: &str) -> Result<(), TranspileError> {
        use regex::Regex;
        let re = Regex::new(
            r"\bconst\s+(?:i8|i16|i32|i64|u8|u16|u32|u64|f32|f64|bool)(?:\s*\[|\s+[a-zA-Z_][a-zA-Z0-9_]*\s*\[)",
        )
        .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        if re.is_match(source) {
            return Err(TranspileError::TransformError(
                "syntax error: arrays are mutable by default and do not support `const` (r6/r18). \
                 Remove `const` from the array declaration, e.g. `i32[2] a = {1, 2};`. \
                 For read-only access to the data, use a slice: `i32[] s = arr[0..2];`"
                    .to_string(),
            ));
        }
        Ok(())
    }

    /// Reject `.to_vec()` on ANY static array (one- or multi-dimensional).
    /// Principle (owner, 2026.09.09): static stays static — no automatic
    /// static->dynamic conversion. Build dynamic arrays with push([]) /
    /// push(v) instead. Dynamic-on-dynamic calls (`c[0].to_vec()` where c is
    /// `i32[][]`) are not affected — the host is not a static array.
    fn reject_static_to_vec(source: &str) -> Result<(), TranspileError> {
        use regex::Regex;

        // 1. names declared as static arrays (1+ [N] groups)
        let decl_re = Regex::new(
            r"\b(?:i8|i16|i32|i64|u8|u16|u32|u64|f32|f64|bool)((?:\[\d+\])+)\s+([a-zA-Z_][a-zA-Z0-9_]*)\b",
        )
        .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        let static_names: HashSet<String> = decl_re
            .captures_iter(source)
            .map(|c| c[2].to_string())
            .collect();

        if static_names.is_empty() {
            return Ok(());
        }

        // 2. every `.to_vec()` call: resolve its host identifier (any chained
        // form included — row-level `m[0].to_vec()` is also a static->dynamic
        // conversion and is rejected the same way)
        let call_re = Regex::new(r"\.to_vec\(\)")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        for m in call_re.find_iter(source) {
            let bytes = source.as_bytes();
            let mut end = m.start(); // position of the '.'
            let mut start = end;
            while start > 0 {
                let c = bytes[start - 1] as char;
                if c.is_ascii_alphanumeric() || c == '_' {
                    start -= 1;
                } else {
                    break;
                }
            }
            if start == end {
                // Host may be an indexed chain like `m[0].to_vec()` — the
                // char before '.' is ']', not an identifier. Fall through to
                // the chain walk below instead of skipping the call.
            }
            // Walk left over index chains: m[0][1].to_vec() -> root m.
            // Row-level m[0].to_vec() is ALSO a static->dynamic conversion
            // and must be rejected the same way.
            let mut pos = start;
            let mut root_start = start;
            loop {
                while pos > 0 && (bytes[pos - 1] as char).is_whitespace() {
                    pos -= 1;
                }
                if pos > 0 && bytes[pos - 1] == b']' {
                    let mut d = 0i32;
                    while pos > 0 {
                        let c = bytes[pos - 1] as char;
                        if c == ']' {
                            d += 1;
                        } else if c == '[' {
                            d -= 1;
                            if d == 0 {
                                pos -= 1;
                                break;
                            }
                        }
                        pos -= 1;
                    }
                    if pos == 0 {
                        break;
                    }
                    let mut s2 = pos;
                    while s2 > 0 {
                        let c = bytes[s2 - 1] as char;
                        if c.is_ascii_alphanumeric() || c == '_' {
                            s2 -= 1;
                        } else {
                            break;
                        }
                    }
                    if s2 == pos {
                        break; // no identifier before the '['
                    }
                    root_start = s2;
                    pos = s2;
                } else {
                    break;
                }
            }
            // root identifier (up to the first '[' / non-word char)
            let mut root_end = root_start;
            while root_end < source.len() {
                let c = source.as_bytes()[root_end] as char;
                if c.is_ascii_alphanumeric() || c == '_' {
                    root_end += 1;
                } else {
                    break;
                }
            }
            let root = &source[root_start..root_end];
            if static_names.contains(root) {
                return Err(TranspileError::TransformError(
                    "syntax error: .to_vec() on a static array is not supported — \
                     a static array stays static (r18), Hust provides no automatic \
                     static-to-dynamic conversion. Build the dynamic array directly \
                     with push([]) / push(v)."
                        .to_string(),
                ));
            }
        }
        Ok(())
    }

    /// Collect names of `const <int-type> NAME = <digits>;` declarations —
    /// compile-time constants usable as array dimensions (2026.09.09).
    /// Float/bool/String consts and expression initializers are NOT included
    /// (they are runtime immutable bindings per r2).
    fn scan_const_dim_names(source: &str) -> HashSet<String> {
        use regex::Regex;
        let re = Regex::new(
            r"\bconst\s+(?:i8|i16|i32|i64|u8|u16|u32|u64)\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*=\s*(\d+)\s*;",
        )
        .unwrap();
        re.captures_iter(source)
            .map(|c| c[1].to_string())
            .collect()
    }

    /// Array dimension expression: an integer literal stays as-is; a const
    /// name gets `as usize` — the const keeps its declared type (e.g. i32,
    /// so plain constant usage still matches i32 signatures, q1 regression
    /// fix 2026.09.12), and the dimension site does the usize conversion.
    fn dim_expr(&self, dim: &str) -> String {
        if dim.chars().all(|c| c.is_ascii_digit()) {
            dim.to_string()
        } else {
            format!("{} as usize", dim)
        }
    }

    /// Array dimensions must be an integer literal or a const name from
    /// scan_const_dim_names. A plain variable (`i32 dims = 5; i32[dims][dims] c;`)
    /// is a syntax error with guidance — fail fast (2026.09.09).
    fn check_array_dimensions(
        source: &str,
        const_names: &HashSet<String>,
    ) -> Result<(), TranspileError> {
        use regex::Regex;
        let re = Regex::new(
            r"\b(?:i8|i16|i32|i64|u8|u16|u32|u64|f32|f64|bool)((?:\[(?:\d+|[a-zA-Z_][a-zA-Z0-9_]*)\])+)\s+[a-zA-Z_][a-zA-Z0-9_]*\s*[;=]",
        )
        .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        let dim_re = Regex::new(r"\[([a-zA-Z_][a-zA-Z0-9_]*)\]")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        for caps in re.captures_iter(source) {
            let dims_str = &caps[1];
            for d in dim_re.captures_iter(dims_str) {
                let dim = &d[1];
                if dim.parse::<usize>().is_err() && !const_names.contains(dim) {
                    return Err(TranspileError::TransformError(format!(
                        "syntax error: array dimension `{}` must be an integer literal or a \
                         const (declare with `const i32 {} = <n>;` — runtime sizes belong to \
                         dynamic arrays `i32[][]`)",
                        dim, dim
                    )));
                }
            }
        }
        Ok(())
    }

    /// C-style array type -> Rust form: i32[5] -> [i32; 5],
    /// i32[2][3] -> [[i32; 3]; 2]. Non-array types pass through.
    fn c_array_type_to_rust(&self, t: &str) -> String {
        use regex::Regex;
        // B42: dims may be a dynamic `[]` (Vec) as well as a fixed `[n]`.
        let re = Regex::new(r"^([a-zA-Z_]\w*)((?:\[[^\[\]]*\])+)$").unwrap();
        if let Some(c) = re.captures(t) {
            let base = &c[1];
            let dims: Vec<String> = Regex::new(r"\[([^\[\]]*)\]")
                .unwrap()
                .captures_iter(&c[2])
                .map(|d| d[1].to_string())
                .collect();
            let mut ty = base.to_string();
            // An empty dimension is a dynamic one: `i32[]` is Vec<i32>.
            // A fixed dimension wraps the element type in a static array.
            for d in dims.iter().rev() {
                if d.is_empty() {
                    ty = format!("Vec<{}>", ty);
                } else {
                    let sz = if d.chars().all(|ch| ch.is_ascii_digit()) {
                        d.clone()
                    } else {
                        d.clone()
                    };
                    ty = format!("[{}; {}]", ty, sz);
                }
            }
            ty
        } else {
            t.to_string()
        }
    }

    /// Reject `const` declarations without initializer (2026.09.09).
    /// `const i32 a;` / `const i32 a, b;` have no value — meaningless as a
    /// constant. Delayed initialization belongs to plain variables.
    fn reject_const_no_init(source: &str) -> Result<(), TranspileError> {
        use regex::Regex;
        let re = Regex::new(
            r"\bconst\s+(?:i8|i16|i32|i64|u8|u16|u32|u64|usize|f32|f64|bool|char|String)\s+[a-zA-Z_][a-zA-Z0-9_]*(?:\s*,\s*[a-zA-Z_][a-zA-Z0-9_]*)*\s*;",
        )
        .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        if re.is_match(source) {
            return Err(TranspileError::TransformError(
                "syntax error: `const` declarations require an initializer (a constant \
                 must have a value). For delayed initialization use plain variables: \
                 `i32 a;` or `i32 a, b, c;`"
                    .to_string(),
            ));
        }
        Ok(())
    }

    /// V0.4: Transform array declarations
    /// i32[5] arr = {1,2,3,4,5}; -> let mut arr: [i32; 5] = [1,2,3,4,5];
    /// i32[5] arr;               -> let mut arr: [i32; 5] = [0; 5];
    /// (no-initializer form: rectangular static array, zero-filled, 2026.09.09)
    fn transform_array_declarations(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        let zero_lit = |t: &str| -> &'static str {
            match t {
                "f32" | "f64" => "0.0",
                "bool" => "false",
                _ => "0",
            }
        };

        // Match: type[size] name = {elements};  (size: literal or const name)
        // Include the trailing semicolon in the match so we replace it completely
        // Support multidimensional: type[size1][size2]... name = {elements};
        let re = Regex::new(r"\b(i8|i16|i32|i64|u8|u16|u32|u64|f32|f64|bool)((?:\[[a-zA-Z0-9_]+\])+)\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*=\s*\{([^}]+)\};")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let result = re.replace_all(source, |caps: &regex::Captures| {
            let type_name = &caps[1];
            let dims_str = &caps[2]; // e.g., "[5][5]" or "[dims][dims]"
            let var_name = &caps[3];
            let elements = &caps[4];
            
            // Parse dimensions
            let dim_re = Regex::new(r"\[([a-zA-Z0-9_]+)\]").unwrap();
            let dims: Vec<String> = dim_re.captures_iter(dims_str)
                .map(|c| self.dim_expr(&c[1]))
                .collect();
            
            
            // Check if elements is just "0" (zero initialization)
            let is_zero_init = elements.trim() == "0";
            
            if is_zero_init {
                // Build nested zero initialization: [[0; N]; M] or [0; N]
                let zero_val = zero_lit(type_name);
                let mut init = format!("[{}; {}]", zero_val, dims[0]);
                for dim in &dims[1..] {
                    init = format!("[{}; {}]", init, dim);
                }
                // Build type annotation: [i32; 5] or [[i32; 5]; 5]
                let mut type_ann = type_name.to_string();
                for dim in &dims {
                    type_ann = format!("[{}; {}]", type_ann, dim);
                }
                format!("let mut {}: {} = {};", var_name, type_ann, init)
            } else {
                // Regular array initialization {1, 2, 3} -> [1, 2, 3]
                // For multidimensional, this needs nested braces, but we don't support that yet
                if dims.len() > 1 {
                    // Multidimensional with non-zero init - not supported yet
                    eprintln!("[Hust Note] multi-dimensional arrays only support {{0}} zero initialization");
                    format!("let mut {}: {};", var_name, dims_str)
                } else {
                    format!("let mut {}: [{}; {}] = [{}];", var_name, type_name, dims[0], elements)
                }
            }
        });

        // No-initializer form: type[size] name;  (mutually exclusive with `= {`)
        let re_no_init = Regex::new(r"\b(i8|i16|i32|i64|u8|u16|u32|u64|f32|f64|bool)\[([a-zA-Z0-9_]+)\]\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*;")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let result = re_no_init.replace_all(&result, |caps: &regex::Captures| {
            let type_name = &caps[1];
            let size = &caps[2];
            let var_name = &caps[3];
            let dim = self.dim_expr(size);
            // No zero-fill (owner principle: initialization is the user's
            // responsibility — uninit binding, rustc guards E0381)
            format!(
                "let mut {}: [{}; {}];",
                var_name,
                type_name,
                dim
            )
        });

        Ok(result.to_string())
    }

    /// V0.1: Transform variable declarations
    /// i32 x = 42; -> let mut x: i32 = 42;
    /// const i32 N = 42; -> const N: usize = 42;   (integer literal:
    ///     compile-time constant, usable as array dimension, 2026.09.09)
    /// const i32 x = expr; -> let x: i32 = expr;   (non-literal initializer:
    ///     immutable binding per r2, NOT usable as array dimension)
    /// const f32 x = 1.5; / const bool x = true; -> let x: <type> = ...;
    fn transform_variable_declarations(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        // 2026-10-17: Protect println! macro calls from variable declaration transformation
        // println!("...") contains strings that may match var decl patterns (e.g. "--- Object...")
        let mut println_macros: Vec<String> = Vec::new();
        let re_println = Regex::new(r"println!\s*\([^;]+\)")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        
        let mut idx = 0;
        let protected_source = re_println.replace_all(source, |caps: &regex::Captures| {
            let placeholder = format!("__HUST_PRINTLN_{}__", idx);
            println_macros.push(caps[0].to_string());
            idx += 1;
            placeholder
        }).to_string();

        // Match: [const] type var = value;  (value captured so the const
        // branch can tell a literal from a runtime expression)
        // NOTE: a `;` inside a string literal in the initializer would
        // truncate the capture — not seen in practice, recorded as a limit.
        // 2026-09-28: Added custom type support (enum, class) - [A-Z]\w*
        // Fix B3: support dynamic array type i32[] in variable declarations
        // 2026-10-17: Add object type dynamic array support (String[], Group[], etc.)
        let re = Regex::new(r"(?:(const)\s+)?\b(i8|i16|i32|i64|u8|u16|u32|u64|usize|f32|f64|bool|char|String|[A-Z]\w*|i8\[\]|i16\[\]|i32\[\]|i64\[\]|u8\[\]|u16\[\]|u32\[\]|u64\[\]|f32\[\]|f64\[\]|bool\[\]|String\[\]|[A-Z]\w*\[\])\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*=\s*([^;]+);")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let result = re.replace_all(&protected_source, |caps: &regex::Captures| {
            let is_const = caps.get(1).is_some();
            let type_name = &caps[2];
            let var_name = &caps[3];
            let value = caps[4].trim();

            // Get the full match and check if this is inside a for loop header
            let full_match = caps.get(0).unwrap();
            let start = full_match.start();

            // Look at the 15 characters before this match
            // Byte-offset lookback must land on a char boundary (CJK comments
            // are 3 bytes/char; a blind `start - 15` can split a codepoint)
            let mut before_start = if start >= 15 { start - 15 } else { 0 };
            while before_start > 0 && !source.is_char_boundary(before_start) {
                before_start -= 1;
            }
            // 2026-10-17: Ensure start is also on a char boundary (CJK chars are 3 bytes)
            let mut safe_start = start;
            while safe_start > 0 && !source.is_char_boundary(safe_start) {
                safe_start -= 1;
            }
            let before = &source[before_start..safe_start];

            // If preceded by "for (" (possibly with whitespace), this is a for loop variable
            // Don't transform it - the for loop transformer will handle it
            let is_for_loop_var = before.contains("for (") || before.contains("for(");

            // Class instantiation `ClassName var = new ClassName(args);` belongs
            // to Rule 13 (transform_class_instantiation), which runs AFTER Rule 9.
            // The 2026-09-28 custom-type extension ([A-Z]\w*) would otherwise
            // swallow it here and emit `let mut var: T = new T(...)` — the
            // literal `new` then reaches rustc untranslated (q8 regression).
            let is_class_instantiation = value.starts_with("new ");

            if is_const
                && !value.is_empty()
                && value.chars().all(|c| c.is_ascii_digit())
            {
                // r5 evolution (2026.09.09, revised 2026.09.12): const +
                // integer literal -> compile-time constant, KEEPING the
                // declared type (const a: i32 = 10) — plain constant usage
                // must still match i32 signatures (q1 regression). Array
                // dimensions get their `as usize` at the dimension site
                // instead (see multi/single array decl).
                format!("const {}: {} = {};", var_name, type_name, value)
            } else if is_const {
                // r2: immutable binding (expression or non-integer literal) —
                // runtime value, not usable as array dimension.
                // r3: String literal init needs .to_string() (owned String)
                if type_name == "String" && value.starts_with('"') {
                    format!("let {}: String = {}.to_string();", var_name, value)
                } else {
                    format!("let {}: {} = {};", var_name, type_name, value)
                }
            } else if is_for_loop_var || is_class_instantiation {
                // Keep original format - for-loop transformer / Rule 13 will
                // handle this declaration downstream
                format!("{} {} = {};", type_name, var_name, value)
            } else if type_name == "String" && value.starts_with('"') {
                // r3: Hust form `String s = "x";` -> owned String.
                // This is the primary owner of that conversion; Rule 11
                // (transform_string_init) only backstops declarations that
                // arrive already in Rust shape, and must not add a second
                // .to_string() here (B38).
                format!("let mut {}: String = {}.to_string();", var_name, value)
            } else if type_name.ends_with("[]") {
                // Fix B3: dynamic array declaration i32[] -> Vec<i32>
                // Array literal {a,b,c} or [a,b,c] -> vec![a, b, c]
                let elem_type = type_name.trim_end_matches("[]");
                let vec_value = if (value.starts_with('{') && value.ends_with('}')) || (value.starts_with('[') && value.ends_with(']')) {
                    let inner = &value[1..value.len()-1];
                    format!("vec![{}]", inner)
                } else {
                    value.to_string()
                };
                format!("let mut {}: Vec<{}> = {};", var_name, elem_type, vec_value)
            } else {
                // regular variable: mutable in Rust ("let mut")
                // Fix B9: module-level variables (outside functions) need "static" instead of "let mut"
                // Rust doesn't allow mutable statics without unsafe, so we use const for literals
                // or static for non-literal initial values
                let is_module_level = !source[..start].contains("fn ");
                if is_module_level {
                    // Check if value is a literal (number or string)
                    let is_literal = value.chars().all(|c| c.is_ascii_digit()) 
                        || (value.starts_with('"') && value.ends_with('"'));
                    if is_literal {
                        format!("const {}: {} = {};", var_name, type_name, value)
                    } else {
                        format!("static {}: {} = {};", var_name, type_name, value)
                    }
                } else {
                    format!("let mut {}: {} = {};", var_name, type_name, value)
                }
            }
        });

        // No-initializer declarations: type name;  /  type a, b, c;
        // (C-style comma list, 2026.09.09) -> one `let mut name: type;` per
        // variable. Delayed initialization — rustc flow analysis guards
        // use-before-assign (E0381). const form rejected at Rule 4.8.
        // Mutually exclusive with the `= value` form above (name followed by
        // `;`, not `=`).
        // nested-class no-init fix (2026-09-29, found by nested_class_test):
        // the type group must accept dotted nested names (`Outer.Inner inner;`),
        // else `[A-Z]\w*` matches only the tail (`Inner inner;`) and leaves
        // `Outer.` dangling -> `Outer.let mut inner: Inner;` (invalid Rust).
        let re_no_init = Regex::new(r"\b(i8|i16|i32|i64|u8|u16|u32|u64|usize|f32|f64|bool|char|String|[A-Z][a-zA-Z0-9_]*(?:\.[A-Z][a-zA-Z0-9_]*)*)\s+([a-zA-Z_][a-zA-Z0-9_]*(?:\s*,\s*[a-zA-Z_][a-zA-Z0-9_]*)*)\s*;")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let result = re_no_init.replace_all(&result, |caps: &regex::Captures| {
            let type_name = &caps[1];
            // Flatten nested class names, same convention as Rule 13
            // (Outer.Inner -> Outer_Inner)
            let rust_type = type_name.replace('.', "_");
            let names: Vec<&str> = caps[2]
                .split(',')
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .collect();
            names
                .iter()
                .map(|n| format!("let mut {}: {};", n, rust_type))
                .collect::<Vec<_>>()
                .join("\n")
        });

        // Restore println! macros from placeholders
        let mut final_result = result.to_string();
        for (i, macro_call) in println_macros.iter().enumerate() {
            let placeholder = format!("__HUST_PRINTLN_{}__", i);
            final_result = final_result.replace(&placeholder, macro_call);
        }

        Ok(final_result)
    }

    /// r45 phase 2 helper: extract assoc-type names (declaration order) per
    /// trait from post-Rule-1 source (`type X;` lines inside `trait N { .. }`).
    /// Fix B12 (2026-10-10): also extract from pre-Rule-1 `interface` form.
    fn extract_trait_assocs(&self, source: &str) -> HashMap<String, Vec<String>> {
        use regex::Regex;
        let mut map: HashMap<String, Vec<String>> = HashMap::new();
        
        // 1. Extract from trait definitions (post-Rule-1)
        let head_re = Regex::new(r"(?m)^\s*trait\s+([A-Za-z_]\w*)[^{;]*\{").unwrap();
        let type_re = Regex::new(r"(?m)type\s+([A-Za-z_]\w*)\s*;").unwrap();
        let bytes = source.as_bytes();
        for caps in head_re.captures_iter(source) {
            let name = caps[1].to_string();
            let mut depth = 0i32;
            let mut i = caps.get(0).unwrap().end() - 1;
            let mut end = bytes.len();
            while i < bytes.len() {
                match bytes[i] {
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            end = i;
                            break;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            let body = &source[caps.get(0).unwrap().end()..end];
            let assocs: Vec<String> = type_re
                .captures_iter(body)
                .map(|c| c[1].to_string())
                .collect();
            if !assocs.is_empty() {
                map.insert(name, assocs);
            }
        }
        
        // 2. Fix B12: Extract from interface definitions (pre-Rule-1)
        // Parse interface shape to get assoc names
        let iface_re = Regex::new(r"(?s)interface\s+(\w+)\s*\{(.*?)\}").unwrap();
        for caps in iface_re.captures_iter(source) {
            let iface_name = caps[1].to_string();
            // Skip if already found in trait form
            if map.contains_key(&iface_name) {
                continue;
            }
            // Parse the interface shape to get assoc names
            if let Ok(shape) = self.parse_interface_shape(&iface_name, &caps[2], source) {
                if !shape.assoc_names.is_empty() {
                    map.insert(iface_name, shape.assoc_names);
                }
            }
        }
        
        map
    }

    /// Render `Iface(T1, T2)` as a `Box<dyn Iface<A1 = T1, A2 = T2>>` type.
    /// Returns None when name is not a known interface (leave for others).
    fn render_dyn_type(
        &self,
        name: &str,
        blanks: &[String],
        assocs: &HashMap<String, Vec<String>>,
    ) -> Option<String> {
        let assoc_list = assocs.get(name)?;
        if blanks.len() != assoc_list.len() {
            return Some(format!(
                "compile_error!(\"interface `{}` has {} blank(s) ({}), but {} type(s) given (r45)\")",
                name,
                assoc_list.len(),
                assoc_list.join(", "),
                blanks.len()
            ));
        }
        let binds: Vec<String> = assoc_list
            .iter()
            .enumerate()
            .map(|(i, a)| format!("{} = {}", a, blanks[i]))
            .collect();
        Some(format!("Box<dyn {}<{}>>", name, binds.join(", ")))
    }

    /// r45 phase 2: transform interface-typed function params/returns.
    ///
    /// `void feed(Printer(String) p) {` -> `fn feed(p: Box<dyn ...>) {`
    /// `Printer(String) makePrinter() {` -> `fn makePrinter() -> Box<dyn ...> {`
    /// Inside interface-returning functions, `return new X(...);` is wrapped
    /// as `return Box::new(new X(...));` (Rule 13 translates the inner new).
    /// Position: AFTER Rule 1 (trait form, assoc extraction works) and BEFORE
    /// Rule 2 (class declarations still present — needed for implements
    /// checks and method-signature fill inference). Class bodies are masked
    /// during matching so class methods don't match the free-function
    /// signature pattern; all slices are taken from the original source
    /// (masking is length-preserving, so coordinates line up).
    fn transform_interface_function_signatures(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        let masked = mask_class_bodies(source);
        let assocs = self.extract_trait_assocs(source);
        if assocs.is_empty() {
            return Ok(source.to_string());
        }

        // r45 phase 3a: interface dynamic-array declarations (`Iface(T)[] v;`),
        // still in Hust form here (Rule 7 runs later). Receiver -> blanks map
        // for `.push(new X())` wrapping below.
        let arr_re = Regex::new(r"\b([A-Z]\w*)\s*\(([^)]*)\)[ \t]*\[\][ \t]*([a-zA-Z_][a-zA-Z0-9_]*)[ \t]*;")
            .unwrap();
        let mut iface_arrays: HashMap<String, (String, Vec<String>)> = HashMap::new();
        for caps in arr_re.captures_iter(source) {
            if !assocs.contains_key(&caps[1]) {
                continue;
            }
            let blanks: Vec<String> = caps[2]
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            iface_arrays.insert(caps[3].to_string(), (caps[1].to_string(), blanks));
        }

        // Param group allows one level of nesting (interface blanks like
        // `Printer(String)` inside the parameter list). Signatures may wrap
        // across lines: `Container(i32, i32)\n c`, so type/name and name/(
        // separators accept any whitespace.
        let re = Regex::new(r"(?m)^[ \t]*((?:pub|public)[ \t]+)?\b(void|i8|i16|i32|i64|u8|u16|u32|u64|usize|f32|f64|bool|char|String|[A-Z]\w*(?:\([^)]*\))?)\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*\(((?:[^()]|\([^()]*\))*)\)\s*\{")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let paren_re = Regex::new(r"^([A-Z]\w*)\s*\(([^)]*)\)$").unwrap();

        // r45 phase 3b: class-variable table for upcast arguments
        // (`feed(tp);` where tp is a TextPrinter).
        let class_var_re = Regex::new(r"\b([A-Z]\w*)[ \t]+([a-zA-Z_][a-zA-Z0-9_]*)[ \t]*=[ \t]*new\s+")
            .unwrap();
        let mut class_vars: HashMap<String, String> = HashMap::new();
        for caps in class_var_re.captures_iter(source) {
            if !assocs.contains_key(&caps[1]) {
                class_vars.insert(caps[2].to_string(), caps[1].to_string());
            }
        }

        // shared parameter-piece pattern (type word may contain one
        // paren group: `Container(i32, i32, i32) c`).
        let param_re = Regex::new(
            r"^([A-Za-z_]\w*(?:[ \t]*\([^()]*\))?)\s+([a-zA-Z_]\w*)$"
        )
        .unwrap();

        // r45 phase 3c-pre: class-method interface-param table, for
        // method-call-site wrapping (`n.notify(new X(), 1)`).
        let meth_head_re = Regex::new(r"\b(?:class)\s+\w+[^{;]*\{").unwrap();
        let mut class_spans: Vec<(usize, usize)> = Vec::new();
        {
            let mut depth = 0i32;
            for m in meth_head_re.find_iter(source) {
                let mut d2 = 0i32;
                let mut i2 = m.end() - 1;
                let mut e2 = source.len();
                let b2 = source.as_bytes();
                while i2 < b2.len() {
                    match b2[i2] {
                        b'{' => d2 += 1,
                        b'}' => {
                            d2 -= 1;
                            if d2 == 0 {
                                e2 = i2 + 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                    i2 += 1;
                }
                class_spans.push((m.start(), e2));
            }
        }
        let _ = &mut class_spans;
        let meth_re = Regex::new(
            r"(?m)^[ \t]*(public[ \t]+)?(void|i8|i16|i32|i64|u8|u16|u32|u64|usize|f32|f64|bool|char|String|[A-Z]\w*(?:\([^)]*\))?)[ \t]+(\w+)[ \t]*\(((?:[^()]|\([^()]*\))*)\)[ \t]*\{",
        )
        .unwrap();
        let mut iface_method_params: HashMap<String, Vec<Option<(String, Vec<String>)>>> =
            HashMap::new();
        for m in meth_re.find_iter(source) {
            if !class_spans.iter().any(|(s, e)| m.start() >= *s && m.end() <= *e) {
                continue;
            }
            let caps = meth_re.captures(&source[m.start()..]).unwrap();
            let params = caps[4].to_string();
            let mut pmap: Vec<Option<(String, Vec<String>)>> = Vec::new();
            let mut d = 0i32;
            let mut seg_start = 0;
            let mut pieces: Vec<(usize, usize)> = Vec::new();
            for (idx, ch) in params.char_indices() {
                match ch {
                    '(' | '[' | '{' => d += 1,
                    ')' | ']' | '}' => d -= 1,
                    ',' if d == 0 => {
                        pieces.push((seg_start, idx));
                        seg_start = idx + 1;
                    }
                    _ => {}
                }
            }
            pieces.push((seg_start, params.len()));
            for (ps, pe) in pieces {
                let piece = params[ps..pe].trim();
                if piece.is_empty() {
                    continue;
                }
                if let Some(pw) = param_re.captures(piece) {
                    let tw = pw[1].trim();
                    if let Some(pc) = paren_re.captures(tw) {
                        if assocs.contains_key(&pc[1]) {
                            let blanks: Vec<String> = pc[2]
                                .split(',')
                                .map(|s| s.trim().to_string())
                                .filter(|s| !s.is_empty())
                                .collect();
                            pmap.push(Some((pc[1].to_string(), blanks)));
                            continue;
                        }
                    }
                }
                pmap.push(None);
            }
            iface_method_params.insert(caps[3].to_string(), pmap);
        }

        let mut result = String::with_capacity(source.len());
        let mut last = 0;
        // r45 phase 2: func name -> per-position interface blanks
        // (None = ordinary parameter) for call-site Box wrapping.
        let mut iface_params: HashMap<String, Vec<Option<(String, Vec<String>)>>> = HashMap::new();
        for caps in re.captures_iter(&masked) {
            let m = caps.get(0).unwrap();
            result.push_str(&source[last..m.start()]);

            let is_pub = caps.get(1).is_some();
            let ret_word = caps[2].to_string();
            let func_name = caps[3].to_string();
            let params = caps[4].to_string();

            // Parameters: interface-typed ones become Box<dyn ..>.
            // Parameters: interface-typed ones become Box<dyn ..>.
            // Split on top-level commas only — interface blanks contain
            // their own commas (`Container(i32, i32, i32) c`).
            let mut param_pieces: Vec<String> = Vec::new();
            {
                let mut d = 0i32;
                let mut seg_start = 0;
                for (idx, ch) in params.char_indices() {
                    match ch {
                        '(' | '[' | '{' => d += 1,
                        ')' | ']' | '}' => d -= 1,
                        ',' if d == 0 => {
                            param_pieces.push(params[seg_start..idx].trim().to_string());
                            seg_start = idx + 1;
                        }
                        _ => {}
                    }
                }
                let tail = params[seg_start..].trim().to_string();
                if !tail.is_empty() {
                    param_pieces.push(tail);
                }
            }
            let mut transformed_params = Vec::new();
            let mut iface_param_map: Vec<Option<(String, Vec<String>)>> = Vec::new();
            for param in param_pieces.iter().map(|s| s.as_str()) {
                let param = param.trim();
                if param.is_empty() {
                    continue;
                }
                if let Some(pw) = param_re.captures(param) {
                    let type_word = pw[1].trim();
                    let var_word = pw[2].trim();
                    if let Some(pc) = paren_re.captures(type_word) {
                        let blanks: Vec<String> = pc[2]
                            .split(',')
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .collect();
                        match self.render_dyn_type(&pc[1], &blanks, &assocs) {
                            Some(dyn_ty) => {
                                transformed_params
                                    .push(format!("mut {}: {}", var_word, dyn_ty));
                                iface_param_map.push(Some((pc[1].to_string(), blanks)));
                            }
                            None => {
                                transformed_params
                                    .push(format!("{}: {}", var_word, type_word));
                                iface_param_map.push(None);
                            }
                        }
                        continue;
                    }
                    // r49/B27: class-typed parameter takes a private copy;
                    // the caller keeps its own variable usable.
                    let first_ch = type_word.chars().next().unwrap_or(' ');
                    if first_ch.is_uppercase() {
                        transformed_params.push(format!("mut {}: {}", var_word, type_word));
                    } else {
                        transformed_params.push(format!("{}: {}", var_word, type_word));
                    }
                    iface_param_map.push(None);
                } else {
                    transformed_params.push(param.to_string());
                    iface_param_map.push(None);
                }
            }
            iface_params.insert(func_name.clone(), iface_param_map);

            // Return type: interface paren form -> Box<dyn ..>
            let (ret_rust, ret_is_iface) = if let Some(rc) = paren_re.captures(&ret_word) {
                let blanks: Vec<String> = rc[2]
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                match self.render_dyn_type(&rc[1], &blanks, &assocs) {
                    Some(dyn_ty) => (dyn_ty, true),
                    None => (ret_word.clone(), false),
                }
            } else {
                (ret_word.clone(), false)
            };

            let vis = if is_pub { "pub " } else { "" };
            let sig = if ret_word == "void" {
                format!("{}fn {}({}) {{", vis, func_name, transformed_params.join(", "))
            } else {
                format!(
                    "{}fn {}({}) -> {} {{",
                    vis,
                    func_name,
                    transformed_params.join(", "),
                    ret_rust
                )
            };
            result.push_str(&sig);

            // Interface-returning body: wrap `return new X(..);`.
            if ret_is_iface {
                let mut depth = 1i32;
                let mut i = m.end();
                let bytes = source.as_bytes();
                let mut body_end = bytes.len();
                while i < bytes.len() {
                    match bytes[i] {
                        b'{' => depth += 1,
                        b'}' => {
                            depth -= 1;
                            if depth == 0 {
                                body_end = i;
                                break;
                            }
                        }
                        _ => {}
                    }
                    i += 1;
                }
                let body = &source[m.end()..body_end];
                let ret_new_re =
                    Regex::new(r"return\s+new\s+([A-Z]\w*)\s*\(([^;]*)\);").unwrap();
                let new_body = ret_new_re
                    .replace_all(body, "return Box::new(new $1($2));")
                    .to_string();
                result.push_str(&new_body);
                last = body_end;
            } else {
                last = m.end();
            }
        }
        result.push_str(&source[last..]);

        // r45 phase 2: call-site wrapping. `feed(new X(args))` where feed's
        // corresponding parameter is interface-typed becomes
        // `feed(Box::new(new X(args)))` (bare-new mop-up translates the
        // inner new later). Blank match checked in Hust terms.
        if !iface_params.is_empty() {
            let bytes = result.as_bytes();
            let mut out = String::with_capacity(result.len());
            let mut prev = 0;
            let mut i = 0;
            while i < bytes.len() {
                // scan identifier
                if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
                    let start = i;
                    while i < bytes.len()
                        && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_')
                    {
                        i += 1;
                    }
                    let name = &result[start..i];
                    // Free-function call path: name must be a known interface-param
                    // function AND be followed by '('. Otherwise fall through
                    // to the receiver.push( path below.
                    let is_free_iface_fn = iface_params.contains_key(name);
                    // skip whitespace, expect '('
                    let mut j = i;
                    while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                        j += 1;
                    }
                    let next_is_paren = j < bytes.len() && bytes[j] == b'(';
                    // receiver.method( path: `name` is followed by `.`.
                    if !is_free_iface_fn || !next_is_paren {
                        // expect: ws* '.' ws* identifier ws* '('
                        let mut j2 = j;
                        if j2 < bytes.len() && bytes[j2] == b'.' {
                            j2 += 1;
                            while j2 < bytes.len()
                                && (bytes[j2] == b' ' || bytes[j2] == b'\t')
                            {
                                j2 += 1;
                            }
                            let mstart = j2;
                            while j2 < bytes.len()
                                && (bytes[j2].is_ascii_alphanumeric() || bytes[j2] == b'_')
                            {
                                j2 += 1;
                            }
                            let method = &result[mstart..j2];
                            while j2 < bytes.len()
                                && (bytes[j2] == b' ' || bytes[j2] == b'\t')
                            {
                                j2 += 1;
                            }
                            if j2 < bytes.len() && bytes[j2] == b'(' {
                                // find matching close paren
                                let open_j = j2;
                                let mut depth_j = 0i32;
                                let mut p_j = open_j;
                                let mut close_j = bytes.len();
                                while p_j < bytes.len() {
                                    match bytes[p_j] {
                                        b'(' => depth_j += 1,
                                        b')' => {
                                            depth_j -= 1;
                                            if depth_j == 0 {
                                                close_j = p_j;
                                                break;
                                            }
                                        }
                                        _ => {}
                                    }
                                    p_j += 1;
                                }
                                if close_j < bytes.len() {
                                    let inner = &result[open_j + 1..close_j];
                                    // Case A: interface-array push
                                    if method == "push"
                                        && iface_arrays.contains_key(name)
                                    {
                                        if let Some((arr_iface, arr_blanks)) =
                                            iface_arrays.get(name)
                                        {
                                            let new_arg_re = Regex::new(
                                                r"^new\s+([A-Z]\w*)\s*\((.*)\)$"
                                            )
                                            .unwrap();
                                            if let Some(ac) =
                                                new_arg_re.captures(inner.trim())
                                            {
                                                let impl_class = ac[1].to_string();
                                                let impl_re = Regex::new(&format!(
                                                    r"class\s+{}\s+implements\s+[^{{]*\b{}",
                                                    regex::escape(&impl_class),
                                                    regex::escape(arr_iface)
                                                ))
                                                .map_err(|e| {
                                                    TranspileError::TransformError(e.to_string())
                                                })?;
                                                if !impl_re.is_match(source) {
                                                    return Err(
                                                        TranspileError::TransformError(format!(
                                                            "class `{}` does not implement interface `{}` (r45)",
                                                            impl_class, arr_iface
                                                        )),
                                                    );
                                                }
                                                let methods = self
                                                    .extract_class_methods_by_name(
                                                        &impl_class, source,
                                                    );
                                                let fills = self.infer_assoc_fills(
                                                    arr_iface, &methods, source,
                                                );
                                                for (bi, (assoc, filled_ty)) in
                                                    fills.iter().enumerate()
                                                {
                                                    if arr_blanks[bi] != *filled_ty {
                                                        return Err(
                                                            TranspileError::TransformError(format!(
                                                                "blank mismatch (r45): `{}` fills `{}` with `{}`, but array `{}` holds `{}({})",
                                                                impl_class, assoc, filled_ty, name,
                                                                arr_iface, arr_blanks.join(", ")
                                                            )),
                                                        );
                                                    }
                                                }
                                                out.push_str(&result[prev..open_j + 1]);
                                                out.push_str(&format!(
                                                    "Box::new({})",
                                                    inner.trim()
                                                ));
                                                prev = close_j;
                                                i = close_j + 1;
                                                continue;
                                            }
                                        }
                                    }
                                    // Case B: method with interface params
                                    if let Some(pmap) = iface_method_params.get(method) {
                                        let arg_pieces = self
                                            .split_top_level_args(inner);
                                        let mut new_args: Vec<String> =
                                            Vec::with_capacity(arg_pieces.len());
                                        let mut changed = false;
                                        for (pos, ap) in arg_pieces.iter().enumerate() {
                                            let arg = ap.trim();
                                            let Some(Some((iface_name, blanks))) =
                                                pmap.get(pos)
                                            else {
                                                new_args.push(arg.to_string());
                                                continue;
                                            };
                                            let new_arg_re = Regex::new(
                                                r"^new\s+([A-Z]\w*)\s*\((.*)\)$"
                                            )
                                            .unwrap();
                                            if let Some(ac) = new_arg_re.captures(arg)
                                            {
                                                let impl_class = ac[1].to_string();
                                                let impl_re = Regex::new(&format!(
                                                    r"class\s+{}\s+implements\s+[^{{]*\b{}",
                                                    regex::escape(&impl_class),
                                                    regex::escape(iface_name)
                                                ))
                                                .map_err(|e| {
                                                    TranspileError::TransformError(e.to_string())
                                                })?;
                                                if !impl_re.is_match(source) {
                                                    return Err(
                                                        TranspileError::TransformError(format!(
                                                            "class `{}` does not implement interface `{}` (r45)",
                                                            impl_class, iface_name
                                                        )),
                                                    );
                                                }
                                                let methods = self
                                                    .extract_class_methods_by_name(
                                                        &impl_class, source,
                                                    );
                                                let fills = self.infer_assoc_fills(
                                                    iface_name, &methods, source,
                                                );
                                                for (bi, (assoc, filled_ty)) in
                                                    fills.iter().enumerate()
                                                {
                                                    if blanks[bi] != *filled_ty {
                                                        return Err(
                                                            TranspileError::TransformError(format!(
                                                                "blank mismatch (r45): `{}` fills `{}` with `{}`, but parameter {} of `{}` declares `{}`",
                                                                impl_class, assoc, filled_ty,
                                                                pos + 1, method, blanks[bi]
                                                            )),
                                                        );
                                                    }
                                                }
                                                new_args.push(format!(
                                                    "Box::new({})",
                                                    arg
                                                ));
                                                changed = true;
                                            } else {
                                                new_args.push(arg.to_string());
                                            }
                                        }
                                        if changed {
                                            out.push_str(&result[prev..open_j + 1]);
                                            out.push_str(&new_args.join(", "));
                                            prev = close_j;
                                            i = close_j + 1;
                                            continue;
                                        }
                                    }
                                }
                            }
                        }
                        i = j + 1;
                        continue;
                    }
                    let param_map = iface_params.get(name).unwrap();
                    // method call? `.`-prefixed: if it is `ifaceArray.push(new X())`,
                    // wrap the argument; otherwise leave untouched.
                    let mut k = start;
                    while k > 0 && (bytes[k - 1] == b' ' || bytes[k - 1] == b'\t') {
                        k -= 1;
                    }
                    if k > 0 && bytes[k - 1] == b'.' {
                        // read receiver identifier before the dot
                        let mut r_end = k - 1;
                        let mut r_start = r_end;
                        while r_start > 0
                            && (bytes[r_start - 1].is_ascii_alphanumeric()
                                || bytes[r_start - 1] == b'_')
                        {
                            r_start -= 1;
                        }
                        let receiver = &result[r_start..r_end];
                        let handled = if name == "push" {
                            if let Some((arr_iface, arr_blanks)) = iface_arrays.get(receiver) {
                                // locate matching close paren for this call
                                let open_j = j;
                                let mut depth_j = 0i32;
                                let mut p_j = open_j;
                                let mut close_j = bytes.len();
                                while p_j < bytes.len() {
                                    match bytes[p_j] {
                                        b'(' => depth_j += 1,
                                        b')' => {
                                            depth_j -= 1;
                                            if depth_j == 0 {
                                                close_j = p_j;
                                                break;
                                            }
                                        }
                                        _ => {}
                                    }
                                    p_j += 1;
                                }
                                if close_j >= bytes.len() {
                                    false
                                } else {
                                let inner = &result[open_j + 1..close_j];
                                let new_arg_re = Regex::new(
                                    r"^new\s+([A-Z]\w*)\s*\((.*)\)$"
                                )
                                .unwrap();
                                if let Some(ac) = new_arg_re.captures(inner.trim()) {
                                    let impl_class = ac[1].to_string();
                                    let impl_re = Regex::new(&format!(
                                        r"class\s+{}\s+implements\s+[^{{]*\b{}",
                                        regex::escape(&impl_class),
                                        regex::escape(arr_iface)
                                    ))
                                    .map_err(|e| TranspileError::TransformError(e.to_string()))?;
                                    if !impl_re.is_match(source) {
                                        return Err(TranspileError::TransformError(format!(
                                            "class `{}` does not implement interface `{}` (r45)",
                                            impl_class, arr_iface
                                        )));
                                    }
                                    let methods =
                                        self.extract_class_methods_by_name(&impl_class, source);
                                    let fills =
                                        self.infer_assoc_fills(arr_iface, &methods, source);
                                    for (bi, (assoc, filled_ty)) in fills.iter().enumerate() {
                                        if arr_blanks[bi] != *filled_ty {
                                            return Err(TranspileError::TransformError(format!(
                                                "blank mismatch (r45): `{}` fills `{}` with `{}`, but array `{}` holds `{}({})",
                                                impl_class, assoc, filled_ty, receiver,
                                                arr_iface, arr_blanks.join(", ")
                                            )));
                                        }
                                    }
                                    out.push_str(&result[prev..open_j + 1]);
                                    out.push_str(&format!("Box::new({})", inner.trim()));
                                    prev = close_j;
                                    true
                                } else {
                                    false
                                }
                                }
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                        let _ = handled;
                        i = j + 1;
                        continue;
                    }
                    // find matching close paren
                    let open = j;
                    let mut depth = 0i32;
                    let mut p = open;
                    let mut close = bytes.len();
                    while p < bytes.len() {
                        match bytes[p] {
                            b'(' => depth += 1,
                            b')' => {
                                depth -= 1;
                                if depth == 0 {
                                    close = p;
                                    break;
                                }
                            }
                            _ => {}
                        }
                        p += 1;
                    }
                    if close >= bytes.len() {
                        break;
                    }
                    let inner = &result[open + 1..close];
                    // split top-level commas
                    let mut args: Vec<String> = Vec::new();
                    let mut d = 0i32;
                    let mut arg_start = 0;
                    for (idx, ch) in inner.char_indices() {
                        match ch {
                            '(' | '[' | '{' => d += 1,
                            ')' | ']' | '}' => d -= 1,
                            ',' if d == 0 => {
                                args.push(inner[arg_start..idx].trim().to_string());
                                arg_start = idx + 1;
                            }
                            _ => {}
                        }
                    }
                    let tail = inner[arg_start..].trim().to_string();
                    if !tail.is_empty() {
                        args.push(tail);
                    }
                    if args.len() != param_map.len() {
                        i = close + 1;
                        continue; // arity mismatch — not this overload shape
                    }
                    let new_arg_re = Regex::new(r"^new\s+([A-Z]\w*)\s*\((.*)\)$").unwrap();
                    let ident_re = Regex::new(r"^[a-zA-Z_][a-zA-Z0-9_]*$").unwrap();
                    let mut changed = false;
                    for (pos, arg) in args.iter_mut().enumerate() {
                        let Some((iface_name, blanks)) = &param_map[pos] else {
                            continue;
                        };
                        let arg_trim = arg.trim().to_string();
                        // r45 phase 3b: upcast argument — an existing class
                        // variable handed over to an interface parameter.
                        if ident_re.is_match(&arg_trim) {
                            if let Some(src_class) = class_vars.get(&arg_trim) {
                                let impl_re = Regex::new(&format!(
                                    r"class\s+{}\s+implements\s+[^{{]*\b{}",
                                    regex::escape(src_class),
                                    regex::escape(iface_name)
                                ))
                                .map_err(|e| TranspileError::TransformError(e.to_string()))?;
                                if !impl_re.is_match(source) {
                                    return Err(TranspileError::TransformError(format!(
                                        "class `{}` does not implement interface `{}` (r45)",
                                        src_class, iface_name
                                    )));
                                }
                                let methods = self.extract_class_methods_by_name(src_class, source);
                                let fills = self.infer_assoc_fills(iface_name, &methods, source);
                                for (bi, (assoc, filled_ty)) in fills.iter().enumerate() {
                                    if blanks[bi] != *filled_ty {
                                        return Err(TranspileError::TransformError(format!(
                                            "blank mismatch (r45): `{}` fills `{}` with `{}`, but parameter {} of `{}` declares `{}`",
                                            src_class, assoc, filled_ty, pos + 1, name, blanks[bi]
                                        )));
                                    }
                                }
                                *arg = format!("Box::new({})", arg_trim);
                                changed = true;
                            }
                            continue;
                        }
                        let Some(ac) = new_arg_re.captures(arg) else {
                            continue;
                        };
                        let impl_class = ac[1].to_string();
                        // blank match check
                        let impl_re = Regex::new(&format!(
                            r"class\s+{}\s+implements\s+[^{{]*\b{}",
                            regex::escape(&impl_class),
                            regex::escape(iface_name)
                        ))
                        .map_err(|e| TranspileError::TransformError(e.to_string()))?;
                        if !impl_re.is_match(source) {
                            return Err(TranspileError::TransformError(format!(
                                "class `{}` does not implement interface `{}` (r45)",
                                impl_class, iface_name
                            )));
                        }
                        let methods = self.extract_class_methods_by_name(&impl_class, source);
                        let fills = self.infer_assoc_fills(iface_name, &methods, source);
                        for (bi, (assoc, filled_ty)) in fills.iter().enumerate() {
                            if blanks[bi] != *filled_ty {
                                return Err(TranspileError::TransformError(format!(
                                    "blank mismatch (r45): `{}` fills `{}` with `{}`, but parameter {} of `{}` declares `{}`",
                                    impl_class, assoc, filled_ty, pos + 1, name, blanks[bi]
                                )));
                            }
                        }
                        *arg = format!("Box::new({})", arg);
                        changed = true;
                    }
                    if changed {
                        out.push_str(&result[prev..open + 1]);
                        out.push_str(&args.join(", "));
                        prev = close;
                    }
                    i = close + 1;
                    continue;
                }
                i += 1;
            }
            out.push_str(&result[prev..]);
            result = out;
        }

        Ok(result)
    }

    /// V0.5: Transform function definitions with return types and visibility
    /// void main() -> fn main()
    /// pub i32 add(i32 a, i32 b) -> pub fn add(a: i32, b: i32) -> i32
    fn transform_function_definitions(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        // Pattern: [public] type name(params) { body }
        // Capture optional public, return type, name, and parameters
        // Note: Must NOT match variable declarations like "i32 i = 0;" or "i32 i();"
        // So we require that the name is followed by (params) directly without = in between
        // 2026.09.25: Support both "pub" and "public" keywords (owner decision: use public)
        // Fix B2: support class types (Capitalized identifiers) as return type
        let re = Regex::new(r"(?m)^\s*((?:pub|public)\s+)?\b(void|i8|i16|i32|i64|u8|u16|u32|u64|usize|f32|f64|bool|char|String|[A-Z][a-zA-Z0-9_]*)((?:\[[a-zA-Z0-9_]*\])*)\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*\(([^)]*)\)\s*\{")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let result = re.replace_all(source, |caps: &regex::Captures| {
            let is_pub = caps.get(1).is_some();
            let ret_base = &caps[2];
            let ret_dims = &caps[3];
            let func_name = &caps[4];
            let params = &caps[5];

            // B42: array return types are translated like parameter types
            // (i32[169] -> [i32; 169], i32[] -> Vec<i32>). Before this the
            // bracket group was not part of the pattern, so the whole header
            // fell through untranslated and rustc reported a syntax error.
            let ret_type_owned;
            let ret_type: &str = if ret_dims.is_empty() {
                ret_base
            } else {
                ret_type_owned = self.c_array_type_to_rust(&format!("{}{}", ret_base, ret_dims));
                &ret_type_owned
            };

            // Transform parameters: "i32 a, i32 b" -> "a: i32, b: i32"
            let transformed_params = self.transform_params(params);

            // Build visibility prefix
            let vis = if is_pub { "pub " } else { "" };

            // Build function signature
            if ret_type == "void" {
                format!("{}fn {}({}) {{", vis, func_name, transformed_params)
            } else {
                format!(
                    "{}fn {}({}) -> {} {{",
                    vis, func_name, transformed_params, ret_type
                )
            }
        });

        Ok(result.to_string())
    }

    // B47: rewrite only the `continue;` statements that belong to THIS loop.
    //
    // A `for` becomes a `while`, so a bare `continue;` would restart the
    // while without advancing the loop variable (the infinite loop Fix A1
    // addressed). Fix A1 substituted every `continue;` in the body, which is
    // wrong as soon as the body holds a nested loop: the inner loop rewrote
    // its own `continue;` first, and the outer pass then matched that fresh
    // `continue;` and prepended the outer updates as well, so one `continue`
    // advanced every enclosing counter at once.
    //
    // The fix walks the body once, tracks brace depth, and substitutes only
    // the occurrences at depth 0 that are not inside a string literal.
    fn inject_update_before_continue(&self, body: &str, update_stmt: &str) -> String {
        let update = update_stmt.trim().trim_end_matches(';');
        if !body.contains("continue;") {
            return body.to_string();
        }
        let id = self.cont_mark_seq.get();
        self.cont_mark_seq.set(id + 1);
        let marker = format!("__HUST_CONT_{}__", id);

        // Nesting depth. The outer for is translated first, while the inner
        // ones are still `for (...)` text, so a bare text replace would put
        // the OUTER update in front of the INNER continuation and the outer
        // counter would run away. Only depth-0 continuations belong to this
        // loop.
        let mut out = String::with_capacity(body.len() + 48);
        let mut depth: i32 = 0;
        let mut in_string = false;
        let mut escaped = false;
        let mut i = 0usize;
        let bytes = body.as_bytes();
        while i < bytes.len() {
            let c = bytes[i] as char;
            if in_string {
                out.push(c);
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    in_string = false;
                }
                i += 1;
                continue;
            }
            if c == '"' {
                in_string = true;
                out.push(c);
                i += 1;
                continue;
            }
            // A nested loop header opens a new level. Skip its parentheses so
            // a `;` or `continue` inside the header is never mistaken for
            // body content.
            if Self::starts_loop_header(&body[i..]) {
                depth += 1;
                // copy the header verbatim up to and including its '('
                while i < bytes.len() {
                    let ch = bytes[i] as char;
                    out.push(ch);
                    i += 1;
                    if ch == '(' {
                        break;
                    }
                }
                continue;
            }
            if c == '(' {
                // Copy this parenthesis group verbatim, up to and including
                // the matching ')'. The group belongs to a loop header that
                // was already counted, so nothing inside it can be a body
                // statement. String literals are honoured while scanning,
                // otherwise a ')' inside "..." would close the group early.
                let mut parens: i32 = 0;
                let mut pstr = false;
                let mut pesc = false;
                while i < bytes.len() {
                    let ch = bytes[i] as char;
                    out.push(ch);
                    i += 1;
                    if pstr {
                        if pesc {
                            pesc = false;
                        } else if ch == '\\' {
                            pesc = true;
                        } else if ch == '"' {
                            pstr = false;
                        }
                        continue;
                    }
                    if ch == '"' {
                        pstr = true;
                        continue;
                    }
                    if ch == '(' {
                        parens += 1;
                    } else if ch == ')' {
                        parens -= 1;
                        if parens == 0 {
                            break;
                        }
                    }
                }
                continue;
            }
            if c == '{' {
                out.push(c);
                i += 1;
                continue;
            }
            if c == '}' {
                if depth > 0 {
                    depth -= 1;
                }
                out.push(c);
                i += 1;
                continue;
            }
            if depth == 0 && body[i..].starts_with("continue;") {
                out.push_str("{ ");
                out.push_str(update);
                out.push_str("; ");
                out.push_str(&marker);
                out.push_str(" }");
                i += "continue;".len();
                continue;
            }
            out.push(c);
            i += 1;
        }
        out
    }

    // True when the slice starts with a loop header keyword followed by
    // optional spaces and an opening parenthesis.
    fn starts_loop_header(s: &str) -> bool {
        for kw in ["for", "while"] {
            if let Some(rest) = s.strip_prefix(kw) {
                let t = rest.trim_start();
                if t.starts_with('(') {
                    return true;
                }
            }
        }
        false
    }

    /// B47 LAYER 3: turn every continue marker back into a `continue;`
    /// statement. Markers exist only so that an outer for-loop pass cannot
    /// mistake an inner loop's rewritten continuation for its own.
    fn restore_continue_marks(&self, source: &str) -> String {
        use regex::Regex;
        let re = Regex::new(r"__HUST_CONT_(\d+)__").unwrap();
        re.replace_all(source, "continue;").to_string()
    }

    /// Transform function parameters
    /// "i32 a, i32 b" -> "a: i32, b: i32"
    fn transform_params(&self, params: &str) -> String {
        if params.trim().is_empty() {
            return String::new();
        }

        let mut result = Vec::new();
        // Split by comma and process each parameter
        for param in params.split(',') {
            let param = param.trim();
            if param.is_empty() {
                continue;
            }

            // Fix B3: support array type parameters
            // i32[169] cells -> cells: [i32; 169]
            // i32[] cells -> cells: Vec<i32>
            let array_re = regex::Regex::new(r"^(i8|i16|i32|i64|u8|u16|u32|u64|f32|f64|bool)\[(\d*)\]\s+([a-zA-Z_][a-zA-Z0-9_]*)$").unwrap();
            if let Some(caps) = array_re.captures(param) {
                let elem_type = &caps[1];
                let size_str = &caps[2];
                let var_name = &caps[3];
                // B44: array parameters are mutable bindings like every other
                // parameter, so the assignment `out[i] = x;` inside the body
                // compiles. Dropping `mut` here made array parameters
                // read-only and failed with E0594.
                if size_str.is_empty() {
                    // Dynamic array: i32[] cells -> cells: Vec<i32>
                    result.push(format!("mut {}: Vec<{}>", var_name, elem_type));
                } else {
                    // Fixed array: i32[169] cells -> cells: [i32; 169]
                    result.push(format!("mut {}: [{}; {}]", var_name, elem_type, size_str));
                }
                continue;
            }

            // Parse "type name"
            let parts: Vec<&str> = param.split_whitespace().collect();
            if parts.len() == 2 {
                let type_name = parts[0];
                let var_name = parts[1];
                // r49/B27: class-typed parameters take a private copy, so the
                // caller keeps its own variable usable (Hust default clone).
                // Hust default mut for parameters (2026-10-10).
                let first_ch = type_name.chars().next().unwrap_or(' ');
                if first_ch.is_uppercase() {
                    result.push(format!("mut {}: {} ", var_name, type_name));
                } else {
                    result.push(format!("mut {}: {}", var_name, type_name));
                }
            } else {
                // Keep as-is if can't parse
                result.push(param.to_string());
            }
        }

        result.join(", ")
    }

    /// V0.2: Transform i++ and i-- to i += 1 and i -= 1
    /// i++ -> i += 1
    /// i-- -> i -= 1
    fn transform_increment_decrement(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        // Match var++ or var--
        let re = Regex::new(r"\b([a-zA-Z_][a-zA-Z0-9_]*)\s*(\+\+|--)\s*;")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let result = re.replace_all(source, |caps: &regex::Captures| {
            let var_name = &caps[1];
            let op = &caps[2];
            if op == "++" {
                format!("{} += 1;", var_name)
            } else {
                format!("{} -= 1;", var_name)
            }
        });

        Ok(result.to_string())
    }

    /// V0.2: Transform C-style for loop to Rust while loop
    /// for (i32 i = 0; i < n; i = i + 1) { body }
    /// -> let mut i: i32 = 0; while i < n { body; i = i + 1; }
    /// for (i32 i = 0; i < n; i++) { body } (with ++ shorthand)
    /// -> let mut i: i32 = 0; while i < n { body; i += 1; }

    /// L1 condition conversion: only handle the exact form "var op xxx.len()"
    /// (both directions), matched with full-string anchors (^ $).
    ///
    /// Design rationale:
    /// - Anchoring the WHOLE condition naturally excludes compound conditions
    ///   like "i + 1 < arr.len()" — those are left untouched so rustc reports
    ///   the type error and the user opts in with an explicit (usize) cast.
    ///   Fail-safe: we never generate wrong code, we just don't help.
    /// - Simple form covers the vast majority of real loops.
    /// Warning for users: prefer "i + 1 < len" over "i < len - 1"; with usize,
    /// "len - 1" underflows when the array is empty.
    /// L1/L1.5 condition conversion (2026.09.11): right side may be
    /// `.len()` (plain or with an index chain) — both usize-typed and force
    /// the i32 loop var to `as usize`. Full-string anchored; compound
    /// conditions pass through. const-name comparison (`i < N`) needs NO
    /// conversion — consts keep their declared i32 type (q1 regression fix).
    fn transform_len_comparison(condition: &str) -> String {
        use regex::Regex;

        let trimmed = condition.trim();

        // Pattern 1 (L1.5, 2026.09.11): var op <base>[index-chain]*.len()
        // e.g. "i < m.len()" AND "j < m[i].len()" — the N-dim row-length
        // traversal form. The bracket chain is preserved verbatim; the
        // index inside gets its as-usize peel later (Rule 18, peeling runs
        // after this pass). Zero brackets degrades to the plain form.
        let re_fwd = Regex::new(
            r"^([a-zA-Z_]\w*)\s*(<=|>=|<|>)\s*([a-zA-Z_]\w*(?:\.[a-zA-Z_]\w*)*(?:\[[^\[\]]+\])*)\.len\(\)$",
        )
        .unwrap();
        if let Some(c) = re_fwd.captures(trimmed) {
            return format!("({} as usize) {} {}.len()", &c[1], &c[2], &c[3]);
        }

        // Pattern 3: xxx.len() op var   e.g. "dynamic.len() > i"
        let re_rev = Regex::new(
            r"^([a-zA-Z_]\w*(?:\.[a-zA-Z_]\w*)*)\.len\(\)\s*(<=|>=|<|>)\s*([a-zA-Z_]\w*)$",
        )
        .unwrap();
        if let Some(c) = re_rev.captures(trimmed) {
            return format!("{}.len() {} ({} as usize)", &c[1], &c[2], &c[3]);
        }

        trimmed.to_string()
    }

    /// Extract the for body starting after the header's `)`. Returns
    /// (body, end_offset) — body includes its trailing `;` (single-statement
    /// form) or the statements inside the braces (block form); end_offset is
    /// exclusive of the terminator. Shared by typed/untyped for passes.
    fn extract_for_body(
        &self,
        source: &str,
        after_header_start: usize,
    ) -> Option<(String, usize)> {
        let after_header = &source[after_header_start..];
        let trimmed_after = after_header.trim_start();
        // Body type: braced iff first non-whitespace char is `{`. Never use
        // find('{') — println format strings like "i = {}" would misroute.
        if trimmed_after.starts_with('{') {
            let open_brace_idx = after_header.len() - trimmed_after.len();
            let body_start_abs = after_header_start + open_brace_idx + 1;
            let mut brace_depth = 1;
            let mut in_string = false;
            let mut body_end_abs = body_start_abs;
            let body_src = &source[body_start_abs..];
            
            for (i, c) in body_src.char_indices() {
                if c == '"' {
                    in_string = !in_string;
                }
                if !in_string {
                    match c {
                        '{' => brace_depth += 1,
                        '}' => {
                            brace_depth -= 1;
                            if brace_depth == 0 {
                                body_end_abs = body_start_abs + i;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
            }
            
            if brace_depth != 0 {
                return None; // malformed, no matching closing brace
            }
            
            Some((
                source[body_start_abs..body_end_abs].trim().to_string(),
                body_end_abs + 1,
            ))
        } else {
            // Single statement: scan to first `;` outside strings; the `;` is
            // consumed as the boundary and re-appended to the body.
            let mut stmt_end = None;
            let mut in_string = false;
            for (i, c) in after_header.char_indices() {
                if c == '"' {
                    in_string = !in_string;
                } else if !in_string && c == ';' {
                    stmt_end = Some(i);
                    break;
                }
            }
            let stmt_end = stmt_end?;
            
            Some((
                format!("{};", after_header[..stmt_end].trim()),
                after_header_start + stmt_end + 1,
            ))
        }
    }

    /// Resolve the variable updated by a marked ++/-- clause.
    fn update_var_name_of(&self, update: &str, default_var: &str) -> String {
        use regex::Regex;
        if update.contains("###HUST_PREFIX###") {
            return Regex::new(r"###HUST_PREFIX###\+\+([a-zA-Z_][a-zA-Z0-9_]*)###HUST_END###")
                .unwrap()
                .captures(update)
                .and_then(|c| c.get(1).map(|m| m.as_str().to_string()))
                .unwrap_or_else(|| default_var.to_string());
        }
        if update.contains("###HUST_POSTFIX###") {
            return Regex::new(r"###HUST_POSTFIX###([a-zA-Z_][a-zA-Z0-9_]*)\+\+###HUST_END###")
                .unwrap()
                .captures(update)
                .and_then(|c| c.get(1).map(|m| m.as_str().to_string()))
                .unwrap_or_else(|| default_var.to_string());
        }
        default_var.to_string()
    }

    /// Build the trailing update statement(s) for a while loop from the for
    /// update clause. Handles (in priority order): code-block updates (with
    /// inner ++/-- conversion), single marked ++/--, plain expressions.
    /// BRANCH ORDER MATTERS — a block almost always contains ++/-- whose
    /// markers would divert it into the single-operator branch (V0.1.8 bug).
    fn build_update_stmt(&self, update: &str, default_var: &str) -> String {
        use regex::Regex;
        let update_trimmed = update.trim();

        if update_trimmed.starts_with('{') && update_trimmed.ends_with('}') {
            let block_content = &update_trimmed[1..update_trimmed.len() - 1].trim();
            let mut processed_block = block_content
                .replace("###HUST_PREFIX###", "")
                .replace("###HUST_POSTFIX###", "")
                .replace("###HUST_END###", "");
            let inc_re = Regex::new(r"\b([a-zA-Z_][a-zA-Z0-9_]*)\s*\+\+").unwrap();
            processed_block = inc_re
                .replace_all(&processed_block, "$1 += 1")
                .to_string();
            let dec_re = Regex::new(r"\b([a-zA-Z_][a-zA-Z0-9_]*)\s*--").unwrap();
            processed_block = dec_re
                .replace_all(&processed_block, "$1 -= 1")
                .to_string();
            return format!("{}\n", processed_block);
        }

        let is_prefix = update.contains("###HUST_PREFIX###");
        let is_postfix = update.contains("###HUST_POSTFIX###");
        if is_prefix || is_postfix {
            let var_name = self.update_var_name_of(update, default_var);
            let is_increment = update.contains("++");
            return if is_increment {
                format!("{} = {} + 1;", var_name, var_name)
            } else {
                format!("{} = {} - 1;", var_name, var_name)
            };
        }

        // Plain expression — always lands at the end of the while block, so
        // the missing `;` is legal as a trailing expression; keep as-is.
        update_trimmed.to_string()
    }

    fn transform_for_loop(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        let mut result = source.to_string();

        // Pattern to match for loop header (body extracted via brace-matching)
        // `usize` is a declarable Hust type (B4) and belongs here too: without
        // it the whole header was passed through verbatim and rustc rejected it.
        let header_re = Regex::new(
            r"for\s*\(\s*(i8|i16|i32|i64|u8|u16|u32|u64|usize)\s+([a-zA-Z_]\w*)\s*=\s*([^;]+)\s*;\s*([^;]+)\s*;\s*([^\)]+)\)"
        ).map_err(|e| TranspileError::TransformError(e.to_string()))?;

        // Step 1: Add markers to preserve prefix/postfix information
        // Postfix: i++ -> ###HUST_POSTFIX###i++###HUST_END###
        let postfix_increment_re = Regex::new(r"(\b[a-zA-Z_][a-zA-Z0-9_]*)\+\+")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        result = postfix_increment_re
            .replace_all(&result, "###HUST_POSTFIX###$1++###HUST_END###")
            .to_string();

        // Postfix: i-- -> ###HUST_POSTFIX###i--###HUST_END###
        let postfix_decrement_re = Regex::new(r"(\b[a-zA-Z_][a-zA-Z0-9_]*)\-\-")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        result = postfix_decrement_re
            .replace_all(&result, "###HUST_POSTFIX###$1--###HUST_END###")
            .to_string();

        // Prefix: ++i -> ###HUST_PREFIX###++i###HUST_END###
        let prefix_increment_re = Regex::new(r"\+\+\s*([a-zA-Z_][a-zA-Z0-9_]*)")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        result = prefix_increment_re
            .replace_all(&result, "###HUST_PREFIX###++$1###HUST_END###")
            .to_string();

        // Prefix: --i -> ###HUST_PREFIX###--i###HUST_END###
        let prefix_decrement_re = Regex::new(r"\-\-\s*([a-zA-Z_][a-zA-Z0-9_]*)")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        result = prefix_decrement_re
            .replace_all(&result, "###HUST_PREFIX###--$1###HUST_END###")
            .to_string();

        // Compile-time constant names (const + integer literal) usable as
        // array dimensions and comparison operands (r33 L1/Patterns)
        let const_names = Self::scan_const_dim_names(source);

        // Step 2: Transform for loops using markers
        // Use two-pass approach: regex for header, brace-matching for body
        loop {
            // Only match the for loop header (no body capture)
            let header_match = match header_re.find(&result) {
                Some(m) => m,
                None => break,
            };

            let header_text = header_match.as_str();
            let caps = header_re.captures(&result).ok_or_else(|| {
                TranspileError::TransformError("Failed to capture for loop header".to_string())
            })?;

            let var_type = &caps[1];
            let var_name = &caps[2];
            let init_value = caps[3].trim();
            let condition = caps[4].trim();
            let update = caps[5].trim();
            
            let (body, full_for_end) = match self.extract_for_body(&result, header_match.end()) {
                Some(x) => x,
                None => break, // malformed body
            };
            let full_for_start = header_match.start();

            // Update statement: block / marked ++/-- / plain (see helper —
            // branch order matters, block must be checked first)
            let const_names = Self::scan_const_dim_names(&result);
            let update_stmt = self.build_update_stmt(update, var_name);

            // L1 condition conversion: "i < arr.len()" -> "(i as usize) < arr.len()"
            // Anchored match — compound conditions are left for rustc to report
            let transformed_condition = Self::transform_len_comparison(condition);

            // Fix A1 / B47: advance this loop's variable before `continue`,
            // touching only the depth-0 continuations (see the helper).
            let fixed_body = self.inject_update_before_continue(&body, &update_stmt);

            // Typed header: the loop variable is declared here (`let mut`)
            let rust_while = format!(
                "let mut {}: {} = {}; while {} {{{}\n{}}}",
                var_name, var_type, init_value, transformed_condition, fixed_body, update_stmt
            );

            result = format!(
                "{}{}{}",
                &result[..full_for_start],
                rust_while,
                &result[full_for_end..]
            );
        }

        // --- Step 2b: untyped for headers (2026.09.09) ---
        // C-style loop variable declared OUTSIDE the loop (paired with the
        // no-initializer declarations): for(i = 1; i < n; i++) { ... }
        // Generates an assignment (`i = 1;`) instead of a `let` — the loop
        // variable must be declared earlier (rustc E0425 otherwise).
        let untyped_re = Regex::new(
            r"for\s*\(\s*([a-zA-Z_]\w*)\s*=\s*([^;]+)\s*;\s*([^;]+)\s*;\s*([^\)]+)\)",
        )
        .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        loop {
            let m = match untyped_re.find(&result) {
                Some(m) => m,
                None => break,
            };
            let caps = untyped_re.captures(&result).ok_or_else(|| {
                TranspileError::TransformError(
                    "Failed to capture untyped for loop header".to_string(),
                )
            })?;

            let var_name = &caps[1];
            let init_value = caps[2].trim();
            let condition = caps[3].trim();
            let update = caps[4].trim();

            let (body, full_for_end) = match self.extract_for_body(&result, m.end()) {
                Some(x) => x,
                None => break, // malformed body
            };
            let full_for_start = m.start();

            let update_stmt = self.build_update_stmt(update, var_name);
            let transformed_condition = Self::transform_len_comparison(condition);

            // Fix A1 / B47 (untyped variant): same depth-aware rewrite.
            let fixed_body = self.inject_update_before_continue(&body, &update_stmt);

            // Untyped header: NO `let` — assignment into the pre-declared
            // loop variable (first assignment completes its delayed init)
            let rust_while = format!(
                "{} = {}; while {} {{{}\n{}}}",
                var_name, init_value, transformed_condition, fixed_body, update_stmt
            );

            result = format!(
                "{}{}{}",
                &result[..full_for_start],
                rust_while,
                &result[full_for_end..]
            );
        }

        // Step 3: Remove all markers (safety cleanup)
        // This ensures no markers remain in final output
        result = result
            .replace("###HUST_PREFIX###", "")
            .replace("###HUST_POSTFIX###", "")
            .replace("###HUST_END###", "");

        // Step 4: Safety check - verify no markers remain
        if result.contains("###HUST_") {
            return Err(TranspileError::TransformError(
                "Internal error: Hust markers not properly removed".to_string(),
            ));
        }

        Ok(result)
    }

    /// Add markers around for loop bodies to protect content
    fn protect_for_bodies(source: &str) -> String {
        use regex::Regex;

        let mut result = source.to_string();
        loop {
            let for_pattern = Regex::new(r"for\s*\([^)]+\)\s*\{").unwrap();

            if let Some(m) = for_pattern.find(&result) {
                let marker = "###FOR_MARKER###";
                result = format!("{}{}{}", &result[..m.end()], marker, &result[m.end()..]);
            } else {
                break;
            }
        }
        result
    }

    /// Extract body between markers
    fn extract_protected_body(source: &str) -> (String, String) {
        let marker = "###FOR_MARKER###";
        if let Some(pos) = source.find(marker) {
            let after_marker = &source[pos + marker.len()..];
            // Find matching closing brace
            let mut depth = 1;
            let mut in_string = false;
            let mut escape = false;

            for (i, c) in after_marker.chars().enumerate() {
                if escape {
                    escape = false;
                    continue;
                }
                if c == '\\' {
                    escape = true;
                    continue;
                }
                if c == '"' {
                    in_string = !in_string;
                    continue;
                }

                if !in_string {
                    match c {
                        '{' => depth += 1,
                        '}' => depth -= 1,
                        _ => {}
                    }
                }

                if depth == 0 {
                    let body = &after_marker[..i];
                    let after = &after_marker[i + 1..];
                    return (body.to_string(), after.to_string());
                }
            }
        }
        (source.to_string(), String::new())
    }

    /// Parse condition like "i < 4" and return (op, limit)
    fn parse_condition<'a>(&self, condition: &'a str) -> (&'a str, &'a str) {
        if condition.contains("<=") {
            ("<=", condition.split("<=").nth(1).unwrap_or("0").trim())
        } else if condition.contains('<') {
            ("<", condition.split('<').nth(1).unwrap_or("0").trim())
        } else if condition.contains(">=") {
            (">=", condition.split(">=").nth(1).unwrap_or("0").trim())
        } else if condition.contains('>') {
            (">", condition.split('>').nth(1).unwrap_or("0").trim())
        } else {
            ("<", "0")
        }
    }

    /// Find the end position of a for loop (including the closing brace)
    fn find_for_loop_end(&self, source: &str, start: usize) -> Option<usize> {
        let mut paren_depth = 0;
        let mut brace_depth = 0;
        let mut in_for = false;

        // char_indices() yields BYTE offsets, required by the slice math below
        // (chars().enumerate() counts chars and breaks on multi-byte input)
        for (i, c) in source[start..].char_indices() {
            match c {
                '(' => {
                    if in_for {
                        paren_depth += 1;
                    }
                }
                ')' => {
                    if in_for {
                        if paren_depth == 0 {
                            // Next character should be {
                            let rest = &source[start + i + 1..];
                            if let Some(j) = rest.find('{') {
                                // Find the matching }
                                let after_brace = &rest[j + 1..];
                                let mut bd = 1;
                                for (k, rc) in after_brace.char_indices() {
                                    match rc {
                                        '{' => bd += 1,
                                        '}' => {
                                            bd -= 1;
                                            if bd == 0 {
                                                return Some(start + i + 1 + j + 1 + k + 1);
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            return None;
                        }
                        paren_depth -= 1;
                    }
                }
                'f' if source[start + i..].starts_with("for (") => {
                    in_for = true;
                }
                _ => {}
            }
        }
        None
    }

    /// Transform a single for loop to while loop
    /// After transform_for_loop_vars, the input is:
    /// for (COND; UPDATE) {
    ///     body
    /// }
    fn transform_single_for_loop(&self, for_loop: &str) -> Option<String> {
        use regex::Regex;

        // Pattern: for (COND; VAR = VAR OP NUM)\s*{ or for (COND; VAR = VAR OP NUM) {
        // Allow optional whitespace and newline between ) and {
        let re = Regex::new(
            r"for\s*\(\s*([^;]+)\s*;\s*([a-zA-Z_]\w*)\s*=\s*([a-zA-Z_]\w*)\s*([\+\-])\s*(\d+)\s*\)\s*\{?"
        ).ok()?;

        let caps = re.captures(for_loop)?;

        let condition = &caps[1].trim();
        let update_var = &caps[2];
        let update_op = &caps[4];

        // Find the body - use marker-based approach to avoid brace matching issues
        let after_header = &for_loop[caps.get(0).unwrap().end()..];
        
        // Use unique markers for braces to avoid nesting issues
        // Generate unique ID using timestamp + counter + memory address
        use std::time::{SystemTime, UNIX_EPOCH};
        use std::sync::atomic::{AtomicUsize, Ordering};
        static MARKER_COUNTER: AtomicUsize = AtomicUsize::new(0);
        let timestamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let counter = MARKER_COUNTER.fetch_add(1, Ordering::SeqCst);
        let addr = for_loop.as_ptr() as usize; // Use memory address as entropy
        let unique_id = format!("{}_{}_{}", timestamp, counter, addr);
        let left_marker = format!("###brace_left_{}###", unique_id);
        let right_marker = format!("###brace_right_{}###", unique_id);
        let left_marker_str = left_marker.as_str();
        let right_marker_str = right_marker.as_str();
        
        // Replace all braces in the for loop with markers first
        let marked_loop = for_loop.replace('{', left_marker_str).replace('}', right_marker_str);
        
        // Now find the body between the first left marker and its matching right marker
        let after_header_marked = &marked_loop[caps.get(0).unwrap().end()..];
        let body_start = after_header_marked.find(left_marker_str)?;
        let body_rest = &after_header_marked[body_start..];
        
        // Find the matching closing marker
        let mut depth = 0;
        let mut body_end = 0;
        let mut pos = 0;
        while pos < body_rest.len() {
            if body_rest[pos..].starts_with(left_marker_str) {
                depth += 1;
                pos += left_marker.len();
            } else if body_rest[pos..].starts_with(right_marker_str) {
                depth -= 1;
                if depth == 0 {
                    body_end = pos;
                    break;
                }
                pos += right_marker.len();
            } else {
                pos += 1;
            }
        }
        
        // Extract body and restore original braces
        let body_marked = &body_rest[left_marker.len()..body_end];
        let body = body_marked.replace(left_marker_str, "{").replace(right_marker_str, "}");
        
        // Build update statement based on operator
        let update_stmt = format!("\n{} {}= {};", update_var, update_op, &caps[5]);
        
        // Build the while loop - ensure proper brace matching
        let trimmed_body = body.trim();
        Some(format!("while {} {{\n{}\n{}}}", condition, trimmed_body, update_stmt))
    }

    /// V0.2: Remove parentheses from if/while conditions (Rust style)
    /// if (x > 5) -> if x > 5
    fn remove_condition_parens(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        // Match: if (condition) { or while (condition) {
        // But NOT for loop headers
        // Replace with: if condition { or while condition {
        let re = Regex::new(r"\b(if|while)\s*\(\s*([^)]+)\s*\)\s*\{")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let result = re.replace_all(source, |caps: &regex::Captures| {
            let keyword = &caps[1];
            let condition = &caps[2];
            format!("{} {} {{", keyword, condition)
        });

        Ok(result.to_string())
    }

    /// V0.3: Transform String initialization with .to_string()
    /// String s = "hello"; -> let mut s: String = "hello".to_string();
    fn transform_string_init(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        // Match: let mut var: String = "value";
        let re = Regex::new(r"let mut ([a-zA-Z_][a-zA-Z0-9_]*): String = ([^;]+);")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let result = re.replace_all(source, |caps: &regex::Captures| {
            let var_name = &caps[1];
            let value = &caps[2];
            // A concatenation chain is handled by Rule 11.2; appending
            // .to_string() to the whole expression would land it on the last
            // operand only (B37). Leave it for the dedicated rule.
            // Ownership split: Rule 9 already rewrote the Hust form
            // (`String s = "x";`) into `let mut s: String = "x".to_string();`.
            // This rule only covers declarations that arrive already in Rust
            // shape, i.e. written by the author that way or produced by
            // another path. A value that already ends in .to_string() is
            // therefore done - appending again was the B38 double call.
            let trimmed = value.trim();
            if value.contains('+') {
                format!("let mut {}: String = {};", var_name, value)
            } else if trimmed.starts_with('"') && !trimmed.ends_with(".to_string()") {
                format!("let mut {}: String = {}.to_string();", var_name, value)
            } else {
                // Keep as-is for non-string-literal values
                format!("let mut {}: String = {};", var_name, value)
            }
        });

        Ok(result.to_string())
    }

    /// Transform string literals in function calls and returns to String
    /// greet("World") -> greet("World".to_string())
    /// return "Hi"; -> return "Hi".to_string();
    fn transform_string_literals_in_functions(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;
        let mut result = source.to_string();
        
        // Pattern 1: Function calls with string literal arguments
        // Match: fn_name("literal") or fn_name(arg1, "literal", ...)
        // We need to find function calls that expect String parameters
        
        // First, find all function definitions with String parameters
        let fn_def_re = Regex::new(r"fn\s+([a-zA-Z_]\w*)\s*\(([^)]*)\)\s*(?:->\s*String\s*)?\{")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        
        let mut string_fn_names: Vec<String> = Vec::new();
        let mut string_return_fns: Vec<String> = Vec::new();
        
        for caps in fn_def_re.captures_iter(&result) {
            let fn_name = caps[1].to_string();
            let params = caps[2].to_string();
            
            // Check if any parameter is String type
            if params.contains("String") {
                string_fn_names.push(fn_name.clone());
            }
            
            // Check if return type is String (captured in the regex)
            let full_match = caps.get(0).unwrap().as_str();
            if full_match.contains("-> String") {
                string_return_fns.push(fn_name);
            }
        }
        
        // Pattern 2: Transform string literal arguments in function calls
        // For each function with String parameters, find calls and transform literals
        for fn_name in &string_fn_names {
            // Match: fn_name(arg1, "literal", ...) or fn_name("literal")
            // This is a simplified approach - we transform all string literals in the call
            let call_re = Regex::new(&format!(
                r"{}\s*\(([^)]+)\)",
                regex::escape(fn_name)
            )).map_err(|e| TranspileError::TransformError(e.to_string()))?;
            
            result = call_re.replace_all(&result, |caps: &regex::Captures| {
                let args = &caps[1];
                // Transform string literals in arguments
                let transformed_args = self.transform_string_literals_in_args(args);
                format!("{}({})", fn_name, transformed_args)
            }).to_string();
        }
        
        // Pattern 3: Transform return statements with string literals
        // return "literal"; -> return "literal".to_string();
        let return_re = Regex::new(r#"return\s+"([^"]+)"\s*;"#)
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        
        result = return_re.replace_all(&result, |caps: &regex::Captures| {
            let literal = &caps[1];
            format!("return \"{}\".to_string();", literal)
        }).to_string();
        
        Ok(result)
    }
    
    /// Helper: Transform string literals in function arguments
    fn transform_string_literals_in_args(&self, args: &str) -> String {
        use regex::Regex;
        
        // Match string literals: "..." (not followed by .to_string())
        // Simple approach: match all string literals, then check if already has .to_string()
        let lit_re = Regex::new(r#""([^"]+)""#).unwrap();
        
        let mut result = String::new();
        let mut last_end = 0;
        
        for caps in lit_re.captures_iter(args) {
            let match_start = caps.get(0).unwrap().start();
            let match_end = caps.get(0).unwrap().end();
            let literal = &caps[1];
            
            // Add text before this match
            result.push_str(&args[last_end..match_start]);
            
            // Check if followed by .to_string()
            let after = &args[match_end..];
            if after.starts_with(".to_string()") {
                // Already has .to_string(), keep as-is
                result.push_str(&format!("\"{}\"", literal));
            } else {
                // Add .to_string()
                result.push_str(&format!("\"{}\".to_string()", literal));
            }
            
            last_end = match_end;
        }
        
        // Add remaining text
        result.push_str(&args[last_end..]);
        
        result
    }

    /// V0.3: Transform pass to ()
    /// pass; -> ();
    fn transform_pass(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        let re =
            Regex::new(r"\bpass\s*;").map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let result = re.replace_all(source, "();");

        Ok(result.to_string())
    }

    /// V0.4: Transform dynamic array declaration
    /// i32[] arr; -> let mut arr: Vec<i32> = Vec::new();
    fn transform_dynamic_array_decl(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        // Match: type[] name; — generalized to N stacked [] groups (2026.09.09),
        // e.g. i32[] v -> Vec<i32>, i32[][] c -> Vec<Vec<i32>>
        let re = Regex::new(
            r"\b(i8|i16|i32|i64|u8|u16|u32|u64|f32|f64|bool)((?:\[\])+)\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*;",
        )
        .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let bracket_re = Regex::new(r"\[\]")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let result = re.replace_all(source, |caps: &regex::Captures| {
            let type_name = &caps[1];
            let dims_str = &caps[2];
            let var_name = &caps[3];

            // Build nested Vec type: innermost is T, one Vec<...> per []
            let mut ty = type_name.to_string();
            let depth = bracket_re.find_iter(dims_str).count();
            for _ in 0..depth {
                ty = format!("Vec<{}>", ty);
            }
            format!("let mut {}: {} = Vec::new();", var_name, ty)
        });

        // B43: array declaration initialised from an expression, not a
        // brace literal. `i32[169] grid = self.flatten(b);` used to fall
        // through every rule and reach rustc with the Hust type syntax
        // intact. Runs after the brace-literal rule, so those keep their
        // own path.
        let re_expr = Regex::new(r"\b(i8|i16|i32|i64|u8|u16|u32|u64|f32|f64|bool|String)(\[[a-zA-Z0-9_]+\])\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*=\s*([^{][^;]*);")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        let result = re_expr.replace_all(&result, |caps: &regex::Captures| {
            let type_name = &caps[1];
            let dim = self.dim_expr(&caps[2][1..caps[2].len() - 1]);
            let var_name = &caps[3];
            let expr = caps[4].trim();
            format!("let mut {}: [{}; {}] = {};", var_name, type_name, dim, expr)
        });

        Ok(result.to_string())
    }

    /// r45 phase 3a: dynamic arrays of interface type (polymorphic
    /// containers, dyn-only by design — fixed arrays are excluded: a dyn
    /// object has no empty state, so `[Box<dyn P>; N]` cannot be legally
    /// initialized; Vec starts from vacuum which fits the no-empty-state
    /// principle).
    ///
    /// `Printer(String)[] ps;` ->
    /// `let mut ps: Vec<Box<dyn Printer<Content = String>>> = Vec::new();`
    /// Runs right after Rule 7 (transform_dynamic_array_decl): its pattern
    /// only claims atomic types, so the paren interface form reaches here
    /// untouched.
    fn transform_interface_array_declarations(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        let assocs = self.extract_trait_assocs(source);
        if assocs.is_empty() {
            return Ok(source.to_string());
        }

        let re = Regex::new(r"\b([A-Z]\w*)\s*\(([^)]*)\)[ \t]*(\[\])[ \t]*([a-zA-Z_][a-zA-Z0-9_]*)[ \t]*;")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let mut result = String::with_capacity(source.len());
        let mut last = 0;
        for caps in re.captures_iter(source) {
            let iface_name = caps[1].to_string();
            let Some(assoc_list) = assocs.get(&iface_name) else {
                continue; // not an interface — leave for other rules
            };
            let blanks: Vec<String> = caps[2]
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            let var_name = caps[4].to_string();

            if blanks.len() != assoc_list.len() {
                return Err(TranspileError::TransformError(format!(
                    "interface `{}` has {} blank(s) ({}), but array `{}` declares {} type(s) (r45)",
                    iface_name,
                    assoc_list.len(),
                    assoc_list.join(", "),
                    var_name,
                    blanks.len()
                )));
            }
            let binds: Vec<String> = assoc_list
                .iter()
                .enumerate()
                .map(|(i, a)| format!("{} = {}", a, blanks[i]))
                .collect();
            let m = caps.get(0).unwrap();
            result.push_str(&source[last..m.start()]);
            result.push_str(&format!(
                "let mut {}: Vec<Box<dyn {}<{}>>> = Vec::new();",
                var_name, iface_name, binds.join(", ")
            ));
            last = m.end();
        }
        result.push_str(&source[last..]);
        Ok(result)
    }

    /// r45 phase 3c: interface params/returns on CLASS methods.
    ///
    /// Class methods cannot be rewritten to Rust form here (Rule 2 splits
    /// classes downstream and expects Hust-shaped method signatures), so the
    /// interface type word is swapped for a self-describing placeholder
    /// (`__hdyn_Ifacename_T1_T2`), which Rule 2 transports untouched;
    /// replace_dyn_placeholders (post-Rule-2) decodes it into
    /// `Box<dyn Iface<Assoc = T...>>`.
    ///
    /// Returns (rewritten_source, placeholders) — placeholders map the
    /// placeholder word to its `Box<dyn ...>` expansion.
    fn rewrite_class_method_interface_types(
        &self,
        source: &str,
        assocs: &HashMap<String, Vec<String>>,
    ) -> Result<(String, HashMap<String, String>), TranspileError> {
        use regex::Regex;
        let mut placeholders: HashMap<String, String> = HashMap::new();

        // locate class body spans (same scan as mask_class_bodies)
        let head_re = Regex::new(r"\b(?:class)\s+\w+[^{;]*\{").unwrap();
        let bytes = source.as_bytes();
        let mut spans: Vec<(usize, usize)> = Vec::new();
        for m in head_re.find_iter(source) {
            let mut depth = 0i32;
            let mut i = m.end() - 1;
            let mut end = bytes.len();
            while i < bytes.len() {
                match bytes[i] {
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            end = i + 1;
                            break;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            spans.push((m.start(), end));
        }
        if spans.is_empty() {
            return Ok((source.to_string(), placeholders));
        }

        // method signature inside a class body (Hust form)
        let meth_re = Regex::new(
            r"(?m)^[ \t]*(public[ \t]+)?(void|i8|i16|i32|i64|u8|u16|u32|u64|usize|f32|f64|bool|char|String|[A-Z]\w*(?:\([^)]*\))?)[ \t]+(\w+)[ \t]*\(((?:[^()]|\([^()]*\))*)\)[ \t]*\{",
        )
        .unwrap();
        let param_word_re = Regex::new(r"^([A-Z]\w*)\s*\(([^)]*)\)$").unwrap();
        let param_re = Regex::new(
            r"^([A-Za-z_]\w*(?:[ \t]*\([^()]*\))?)\s+([a-zA-Z_]\w*)$"
        )
        .unwrap();

        let mut out = String::with_capacity(source.len());
        let mut prev = 0;
        for m in meth_re.find_iter(source) {
            // only class-body methods
            if !spans.iter().any(|(s, e)| m.start() >= *s && m.end() <= *e) {
                continue;
            }
            let caps = meth_re.captures(&source[m.start()..]).unwrap();
            let ret_word = caps[2].to_string();
            let params = caps[4].to_string();

            // rewrite params
            let mut new_params = Vec::new();
            let mut any = false;
            {
                let mut d = 0i32;
                let mut seg_start = 0;
                let mut pieces: Vec<(usize, usize)> = Vec::new();
                for (idx, ch) in params.char_indices() {
                    match ch {
                        '(' | '[' | '{' => d += 1,
                        ')' | ']' | '}' => d -= 1,
                        ',' if d == 0 => {
                            pieces.push((seg_start, idx));
                            seg_start = idx + 1;
                        }
                        _ => {}
                    }
                }
                pieces.push((seg_start, params.len()));
                for (ps, pe) in pieces {
                    let piece = params[ps..pe].trim();
                    if piece.is_empty() {
                        continue;
                    }
                    if let Some(pw) = param_re.captures(piece) {
                        let tw = pw[1].trim();
                        let vn = pw[2].trim();
                        if let Some(pc) = param_word_re.captures(tw) {
                            let blanks: Vec<String> = pc[2]
                                .split(',')
                                .map(|s| s.trim().to_string())
                                .filter(|s| !s.is_empty())
                                .collect();
                            if let Some(dyn_ty) =
                                self.render_dyn_type(&pc[1], &blanks, assocs)
                            {
                                if dyn_ty.starts_with("compile_error!") {
                                    new_params.push(piece.to_string());
                                    continue;
                                }
                                // self-describing placeholder:
                                // __hdyn_Ifacename_T1_T2
                                let mut ph = format!("__hdyn_{}", &pc[1]);
                                for b in &blanks {
                                    ph.push('_');
                                    ph.push_str(b);
                                }
                                placeholders.insert(ph.clone(), dyn_ty);
                                new_params.push(format!("{} {}", ph, vn));
                                any = true;
                                continue;
                            }
                        }
                    }
                    new_params.push(piece.to_string());
                }
            }

            // rewrite return type
            let mut new_ret = ret_word.clone();
            if let Some(rc) = param_word_re.captures(&ret_word) {
                let blanks: Vec<String> = rc[2]
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                if let Some(dyn_ty) = self.render_dyn_type(&rc[1], &blanks, assocs) {
                    if !dyn_ty.starts_with("compile_error!") {
                        let mut ph = format!("__hdyn_{}", &rc[1]);
                        for b in &blanks {
                            ph.push('_');
                            ph.push_str(b);
                        }
                        placeholders.insert(ph.clone(), dyn_ty);
                        new_ret = ph;
                        any = true;
                    }
                }
            }

            if !any {
                continue;
            }
            // rebuild the signature span: pub + ret + name + params + '{'
            let pub_word = caps
                .get(1)
                .map(|g| g.as_str().to_string())
                .unwrap_or_default();
            out.push_str(&source[prev..m.start()]);
            out.push_str(&format!(
                "{}{} {}({}) {{",
                pub_word, new_ret, &caps[3], new_params.join(", ")
            ));
            prev = m.end();
        }
        out.push_str(&source[prev..]);
        Ok((out, placeholders))
    }

    /// r45 phase 3c (post-Rule-2): decode `__hdyn_Ifacename_T1_T2`
    /// placeholders into `Box<dyn Iface<Assoc = T...>>`.
    fn replace_dyn_placeholders(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;
        let re = Regex::new(r"\b__hdyn_([A-Za-z_]\w*)")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        // self-describing: decode iface + blanks from the word itself
        let assocs = self.extract_trait_assocs(source);
        // parameter position after Rule 2 is `name: __hdyn_Iface_T`;
        // dyn methods take &mut self, so the binding must be mutable
        // (free-function path marks it mut too). Consume an existing `mut `
        // and re-emit exactly one, avoiding `mut mut p`.
        let param_re = Regex::new(r"(?m)([ \t,(])(?:mut )?([a-zA-Z_]\w*): __hdyn_([A-Za-z_]\w*)")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        let decoded_param = |caps: &regex::Captures| -> String {
            let word = &caps[3];
            let (iface, blanks_str) = match word.find('_') {
                Some(k) => (&word[..k], &word[k + 1..]),
                None => (word, ""),
            };
            let blanks: Vec<String> = if blanks_str.is_empty() {
                Vec::new()
            } else {
                blanks_str.split('_').map(|s| s.to_string()).collect()
            };
            match self.render_dyn_type(iface, &blanks, &assocs) {
                Some(ty) if !ty.starts_with("compile_error!") => {
                    format!("{}mut {}: {}", &caps[1], &caps[2], ty)
                }
                _ => caps[0].to_string(),
            }
        };
        let stage1 = param_re.replace_all(source, decoded_param);
        // return-type position: bare placeholder word.
        let result = re.replace_all(&stage1, |caps: &regex::Captures| {
            let word = &caps[1];
            let (iface, blanks_str) = match word.find('_') {
                Some(k) => (&word[..k], &word[k + 1..]),
                None => (word, ""),
            };
            let blanks: Vec<String> = if blanks_str.is_empty() {
                Vec::new()
            } else {
                blanks_str.split('_').map(|s| s.to_string()).collect()
            };
            match self.render_dyn_type(iface, &blanks, &assocs) {
                Some(ty) if !ty.starts_with("compile_error!") => ty,
                _ => caps[0].to_string(),
            }
        });
        Ok(result.to_string())
    }

    /// split `a, new X(b, c), d` into ["a", "new X(b, c)", "d"] at
    /// top-level commas (paren/bracket/brace depth aware).
    fn split_top_level_args(&self, s: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut d = 0i32;
        let mut seg_start = 0;
        for (idx, ch) in s.char_indices() {
            match ch {
                '(' | '[' | '{' => d += 1,
                ')' | ']' | '}' => d -= 1,
                ',' if d == 0 => {
                    out.push(s[seg_start..idx].trim().to_string());
                    seg_start = idx + 1;
                }
                _ => {}
            }
        }
        let last = s[seg_start..].trim().to_string();
        if !last.is_empty() {
            out.push(last);
        }
        out
    }

    /// `x.push([])` -> `x.push(Vec::new())`: pushing an empty array literal
    /// creates a new row for nested dynamic arrays (Vec<Vec<T>>).
    fn translate_empty_push(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;
        let re = Regex::new(r"\.push\(\[\]\)")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        Ok(re.replace_all(source, ".push(Vec::new())").to_string())
    }

    /// Array literal assignment: `x.f = {a, b, c};` -> `x.f = [a, b, c];`
    /// (Rust parses `{a, b, c}` as a block expression — array literals on
    /// assignment need `[...]`. 2026.09.18, found by owner's q5.)
    /// One nesting level; nested `{{..},{..}}` literals not yet handled.
    fn transform_array_literal_assign(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;
        // target = identifier, optionally with an index/method suffix
        let re = Regex::new(
            r"((?:\b[a-zA-Z_]\w*)+(?:\[[^\[\]]+\]|\.\w+\([^()]*\))*)\s*=\s*\{([^{}]+)\}\s*;",
        )
        .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let result = re.replace_all(source, |caps: &regex::Captures| {
            let target = &caps[1];
            let elements = caps[2].trim();
            format!("{} = [{}];", target, elements)
        });

        Ok(result.to_string())
    }

    /// String literal assignment: `x.f = "Alice";` -> `x.f = "Alice".to_string();`
    /// (a bare "..." is &str; String targets need .to_string() — r3 covered
    /// declarations, this covers assignments. 2026.09.18, owner's q5.)
    /// The string literal is captured as a WHOLE group (group 2, with
    /// escape-sequence support) — no boundary assumptions from substring
    /// slicing, so trailing `;` or any following text never leaks in.
    /// `!=` comparisons are skipped (char before target is `!`).
    fn translate_string_assign(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;
        let re = Regex::new(r#"([a-zA-Z_][\w.\[\]]*)\s*=\s*("(?:[^"\\]|\\.)*")\s*;"#)
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let mut replacements: Vec<(usize, usize, String)> = Vec::new();
        for caps in re.captures_iter(source) {
            let m = caps.get(0).unwrap();
            // skip `!=` comparisons (char before the match, skipping spaces,
            // is `!` — matches `x != "y"`; `==` cannot match this pattern's
            // single `=` so no false positives there)
            let bytes = source.as_bytes();
            let mut p = m.start();
            while p > 0 && (bytes[p - 1] as char).is_whitespace() {
                p -= 1;
            }
            if p > 0 && bytes[p - 1] == b'!' {
                continue;
            }
            let target = caps[1].trim();
            let strlit = &caps[2]; // exact literal, quotes included
            replacements.push((
                m.start(),
                m.end(),
                format!("{} = {}.to_string();", target, strlit),
            ));
        }

        let mut result = source.to_string();
        for (start, end, rep) in replacements.into_iter().rev() {
            result = format!("{}{}{}", &result[..start], rep, &result[end..]);
        }

        Ok(result)
    }

    /// V0.4: Transform multi-dimensional array declaration
    /// 2026.09.08 dimension generalization (拆离法 sibling):
    /// i32[3][4] matrix = {{1,2,3,4},{5,6,7,8},{9,10,11,12}};
    /// -> let mut matrix: [[i32; 4]; 3] = [[1,2,3,4],[5,6,7,8],[9,10,11,12]];
    /// i32[2][2][2] cube = {{{1,2},{3,4}},{{5,6},{7,8}}};
    /// -> let mut cube: [[[i32; 2]; 2]; 2] = [[[1,2],[3,4]],[[5,6],[7,8]]];
    /// The regex captures the whole dimension string "[s1][s2]...[sn]" WITHOUT
    /// counting levels; the Rust type is built by looping dims right-to-left
    /// (rightmost = innermost), matching the 2-D behavior this replaces.
    fn transform_multi_array_decl(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        // 2+ adjacent dimension groups (size: literal or const name); 1-D is
        // handled by transform_array_declarations
        let re = Regex::new(
            r"(?m)\b(i8|i16|i32|i64|u8|u16|u32|u64|f32|f64|bool)((?:\[(?:\d+|[a-zA-Z_][a-zA-Z0-9_]*)\]){2,})\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*=\s*\{([\s\S]*?)\}\s*;",
        )
        .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let dim_re = Regex::new(r"\[([a-zA-Z0-9_]+)\]")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let result = re.replace_all(source, |caps: &regex::Captures| {
            let type_name = &caps[1];
            let dims_str = &caps[2];
            let var_name = &caps[3];
            let elements = &caps[4];

            // Build Rust type: loop dims right-to-left, rightmost dim innermost
            let mut ty = type_name.to_string();
            let dims: Vec<_> = dim_re.captures_iter(dims_str).collect();
            for d in dims.iter().rev() {
                ty = format!("[{}; {}]", ty, self.dim_expr(&d[1]));
            }

            // Check if elements is just "0" (zero initialization)
            let is_zero_init = elements.trim() == "0";
            
            if is_zero_init {
                // Build nested zero initialization: [[0; N]; M] or [0; N]
                let zero_val = match type_name {
                    "f32" | "f64" => "0.0",
                    "bool" => "false",
                    _ => "0",
                };
                let mut init = format!("[{}; {}]", zero_val, self.dim_expr(&dim_re.captures_iter(dims_str).next().unwrap()[1]));
                for d in dim_re.captures_iter(dims_str).skip(1) {
                    init = format!("[{}; {}]", init, self.dim_expr(&d[1]));
                }
                format!("let mut {}: {} = {};", var_name, ty, init)
            } else {
                // Element braces -> brackets (per-char replace, depth-agnostic)
                let rust_elements = elements
                    .replace("{", "[")
                    .replace("}", "]")
                    .replace(";", "");

                format!(
                    "let mut {}: {} = [{}];",
                    var_name,
                    ty,
                    rust_elements.trim()
                )
            }
        });

        // No-initializer form: type[d1][d2]...[dn] name;  (size: literal or
        // const name)
        // Rectangular static array, zero-filled to the same nesting depth
        // (mutually exclusive with the `= { ... }` initializer form above)
        let re_no_init = Regex::new(
            r"(?m)\b(i8|i16|i32|i64|u8|u16|u32|u64|f32|f64|bool)((?:\[(?:\d+|[a-zA-Z_][a-zA-Z0-9_]*)\]){2,})\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*;",
        )
        .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let result = re_no_init.replace_all(&result, |caps: &regex::Captures| {
            let type_name = &caps[1];
            let dims_str = &caps[2];
            let var_name = &caps[3];

            let zero_lit = match type_name {
                "f32" | "f64" => "0.0",
                "bool" => "false",
                _ => "0",
            };

            // Build type and zero value in the same right-to-left nesting
            let mut ty = type_name.to_string();
            let mut val = zero_lit.to_string();
            let dims: Vec<_> = dim_re.captures_iter(dims_str).collect();
            for d in dims.iter().rev() {
                let n = &d[1];
                ty = format!("[{}; {}]", ty, self.dim_expr(n));
            }

            // No zero-fill (owner principle 2026.09.12: initialization is the
            // user's responsibility — uninit binding, rustc flow analysis
            // guards use-before-assign E0381)
            format!("let mut {}: {};", var_name, ty)
        });

        Ok(result.to_string())
    }

    /// Transpile and write to file
    pub fn transpile_to_file(
        &self,
        input_path: &PathBuf,
        output_path: &PathBuf,
    ) -> Result<(), TranspileError> {
        let result = self.transpile_file(input_path)?;
        std::fs::write(output_path, result)?;
        Ok(())
    }

    /// V0.5: Transpile multiple modules into a single Rust file
    /// Merges all modules, handling imports, visibility, and namespaces
    /// 2026.09.25: Namespace support - auto-resolve function calls with prefixes
    pub fn transpile_modules(
        &self,
        modules: &[Module],
        entry_module: &Module,
    ) -> Result<String, TranspileError> {
        use crate::namespace::{NamespaceRegistry, FunctionInfo, ClassInfo};
        use regex::Regex;

        let mut registry = NamespaceRegistry::new();
        let mut module_sources: Vec<(String, String, String)> = Vec::new(); // (name, source, file_path)
        let mut all_rust_use_statements: Vec<String> = Vec::new(); // Fix B1: collect use statements across all modules

        // Phase 1: Parse all namespace declarations and build registry
        for module in modules {
            let file_path = module.path.to_string_lossy().to_string();
            
            // Parse namespace declaration
            let (ns, after_ns) = registry
                .parse_declaration(&module.source, &file_path)
                .map_err(|e| TranspileError::TransformError(e.to_string()))?;

            let ns_name = ns.unwrap_or_else(|| registry.default_space.clone());

            // Parse use statements
            let (_uses, remaining) = registry.parse_use_statements(&after_ns, &file_path);

            // Unknown system namespaces are teaching errors, not warnings:
            // silently dropping `use RUST.UNKNOWN.*` hid the mistake until
            // the symbol was used later.
            if !registry.errors.is_empty() {
                return Err(TranspileError::TransformError(
                    registry.errors.join("\n\n"),
                ));
            }

            // 2026.10.06: Generate Rust use statements from parsed RUST system namespace imports
            // This must happen AFTER parse_use_statements (which collects rust_imports)
            let rust_use_statements = self.generate_rust_use_statements_from_registry(&registry, &file_path)?;
            // Fix B1: collect use statements, deduplicate later
            if !rust_use_statements.is_empty() {
                for stmt in rust_use_statements.lines() {
                    let stmt = stmt.trim().to_string();
                    if !stmt.is_empty() && !all_rust_use_statements.contains(&stmt) {
                        all_rust_use_statements.push(stmt);
                    }
                }
            }
            let remaining = remaining; // no longer prepending use statements here

            // 2026.10.06: Display warnings from namespace parsing (e.g., unrecognized system namespaces)
            for warning in &registry.warnings {
                eprintln!("[Hust Warning] {}", warning);
            }

            // Extract function declarations for registry
            // r44 fix: mask class/interface bodies first — class methods are
            // class-scoped, not namespace-scoped. Without masking, two
            // implementors sharing a method name (a core shape-interface
            // scenario) get registered twice and resolve_function reports a
            // bogus AmbiguousCall (printer_shape_test regression).
            let masked_src = mask_class_bodies(&remaining);

            // Fix B2: support class types (Capitalized identifiers) as return type
            let func_re = Regex::new(r"(?m)^\s*(public\s+)?\b(void|i8|i16|i32|i64|u8|u16|u32|u64|usize|f32|f64|bool|char|String|[A-Z][a-zA-Z0-9_]*)\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*\(([^)]*)\)\s*\{")
                .map_err(|e| TranspileError::TransformError(e.to_string()))?;

            
            for caps in func_re.captures_iter(&masked_src) {
                let is_pub = caps.get(1).is_some();
                let ret_type = caps[2].to_string();
                let func_name = caps[3].to_string();
                let params = caps[4].to_string();

                
                registry.register_function(FunctionInfo {
                    name: func_name,
                    namespace: ns_name.clone(),
                    is_public: is_pub,
                    params,
                    ret_type,
                });
            }

            // Extract class declarations for registry (with inheritance detection)
            let class_re = Regex::new(r"(?m)^\s*class\s+([a-zA-Z_][a-zA-Z0-9_]*)(?:\s+extends\s+([a-zA-Z_][a-zA-Z0-9_]*))?")
                .map_err(|e| TranspileError::TransformError(e.to_string()))?;

            for caps in class_re.captures_iter(&remaining) {
                let class_name = caps[1].to_string();
                let parent_class = caps.get(2).map(|m| m.as_str().to_string());
                
                // Check for nested classes (Class.Inner patterns in source)
                let nested_re = Regex::new(&format!(r"{}\.([a-zA-Z_][a-zA-Z0-9_]*)", class_name))
                    .map_err(|e| TranspileError::TransformError(e.to_string()))?;
                
                let mut nested = std::collections::HashMap::new();
                for ncaps in nested_re.captures_iter(&remaining) {
                    let inner_name = ncaps[1].to_string();
                    let full_path = format!("{}.{}", class_name, inner_name);
                    nested.insert(inner_name, full_path);
                }
                
                registry.register_class(ClassInfo {
                    name: class_name.clone(),
                    namespace: ns_name.clone(),
                    is_public: true, // TODO: parse public keyword
                    parent: parent_class.clone(),
                    nested,
                    methods: std::collections::HashMap::new(),
                });
                
                // Apply inheritance (过继) - move parent to child's namespace
                if let Some(parent) = parent_class {
                    registry.apply_inheritance(&class_name, &parent, &ns_name);
                }
            }

            module_sources.push((module.name.clone(), remaining, file_path));
        }

        // Phase 2: Transpile with namespace resolution
        let mut all_code = String::new();

        // Add a comment header
        all_code.push_str("// Generated by Hust transpiler\n");
        all_code.push_str("// Multi-module compilation with namespace support\n\n");

        // 2026.10.04: Generate Rust use statements from collected RUST system namespace imports
        let mut rust_use_statements = Vec::new();
        for (_file, imports) in &registry.rust_imports {
            for import in imports {
                if let Some(stmt) = crate::rust_mappings::get_rust_use(&import.hust_path, &import.item) {
                    if !rust_use_statements.contains(&stmt) {
                        rust_use_statements.push(stmt);
                    }
                }
            }
        }
        if !rust_use_statements.is_empty() {
            all_code.push_str(&rust_use_statements.join("\n"));
            all_code.push_str("\n\n");
        }

        // Transpile each module (except entry) as a separate section
        for (name, source, _file_path) in &module_sources {
            if name != &entry_module.name {
                all_code.push_str(&format!("// Module: {}\n", name));
                let transpiled = self.transpile(source)?;
                all_code.push_str(&transpiled);
                all_code.push_str("\n\n");
            }
        }

        // Transpile entry module last (main function)
        all_code.push_str(&format!("// Entry module: {}\n", entry_module.name));
        let entry_source = module_sources
            .iter()
            .find(|(n, _, _)| n == &entry_module.name)
            .map(|(_, s, _)| s.clone())
            .unwrap_or_else(|| entry_module.source.clone());

        let entry_transpiled = self.transpile(&entry_source)?;
        all_code.push_str(&entry_transpiled);

        // Phase 2.5: Detect function name conflicts across namespaces
        // Build a map of function name -> list of namespaces
        let mut func_namespaces: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
        for funcs in registry.functions.values() {
            for func in funcs {
                func_namespaces
                    .entry(func.name.clone())
                    .or_insert_with(Vec::new)
                    .push(func.namespace.clone());
            }
        }
        
        // Check for conflicts (same function name in multiple namespaces)
        for (func_name, namespaces) in &func_namespaces {
            if namespaces.len() > 1 {
                // Check if this function is called in the original source (before transpilation)
                for (_, source, _) in &module_sources {
                    // Simple pattern: funcName( (not preceded by . or word char)
                    let pattern = format!(r"(^|[^.\w]){}\s*\(", regex::escape(func_name));
                    if let Ok(re) = Regex::new(&pattern) {
                        if re.is_match(source) {
                            // Function is called but exists in multiple namespaces - conflict!
                            return Err(TranspileError::TransformError(format!(
                                "Error: ambiguous function call '{}'\n\
                                 Found in multiple namespaces: {}\n\
                                 Help: use explicit namespace prefix, e.g., {}.{}(...)",
                                func_name,
                                namespaces.join(", "),
                                namespaces[0], func_name
                            )));
                        }
                    }
                }
            }
        }

        // Phase 3: Post-process - resolve namespace calls with `.` separator
        // Build set of known function names that need prefix
        let known_funcs: std::collections::HashSet<String> = registry
            .functions
            .keys()
            .cloned()
            .collect();

        // For each known function, replace bare calls with namespaced calls
        // Fix B1: use statements are already in all_code from per-module prepending
        let mut result = all_code;
        for func_name in &known_funcs {
            // Skip main - it's the entry point
            if func_name == "main" {
                continue;
            }

            // Find the namespace for this function (using entry file context)
            let entry_file = module_sources
                .iter()
                .find(|(n, _, _)| n == &entry_module.name)
                .map(|(_, _, f)| f.clone())
                .unwrap_or_default();
            
            
            if let Ok(Some(ns)) = registry.resolve_with_imports(func_name, &entry_file, &registry.default_space) {
                if ns != registry.default_space {
                    // Replace bare calls with namespaced calls using `.` separator
                    // Match: funcName( but not: ns.funcName( or .funcName(
                    let pattern = format!(r"(?<![.\w]){}\s*\(", regex::escape(func_name));
                    if let Ok(re) = Regex::new(&pattern) {
                        result = re
                            .replace_all(&result, format!("{}::{}(", ns, func_name))  // Rust uses ::
                            .to_string();
                    }
                }
            } else {
            }
        }

        // Phase 3.5: Handle alias calls (mo.funcName) and namespace calls (ns.funcName)
        // Get entry file for use statement lookup
        let entry_file_for_alias = module_sources
            .iter()
            .find(|(n, _, _)| n == &entry_module.name)
            .map(|(_, _, f)| f.clone())
            .unwrap_or_default();
        
        // Get all use statements from entry file
        if let Some(uses) = registry.use_statements.get(&entry_file_for_alias) {
            for use_stmt in uses {
                // Handle alias: use ns as alias; → alias.funcName( → funcName(
                // Namespace is logical grouping, all functions are in same crate
                if let Some(alias) = &use_stmt.alias {
                    // Replace alias.funcName( with funcName(
                    let pattern = format!(r"{}\.(\w+)\s*\(", regex::escape(alias));
                    if let Ok(re) = Regex::new(&pattern) {
                        result = re
                            .replace_all(&result, "${1}(")
                            .to_string();
                    }
                }
            }
        }

        // Phase 3.6: Handle namespace direct calls (ns.funcName) and detect non-public calls
        // Get all namespaces from registry
        let all_namespaces: Vec<String> = registry.spaces.keys().cloned().collect();
        
        for ns in &all_namespaces {
            // Skip system namespaces
            if ns == "RUST" || ns == "HUST" || NamespaceRegistry::is_reserved_namespace(ns) {
                continue;
            }
            
            // Find all functions in this namespace
            let ns_functions: Vec<_> = registry.functions.values()
                .flatten()
                .filter(|f| f.namespace == *ns)
                .collect();
            
            for func in ns_functions {
                // Check if function is called as ns.funcName(
                let pattern = format!(r"{}\.{}", regex::escape(ns), regex::escape(&func.name));
                if let Ok(re) = Regex::new(&pattern) {
                    if re.is_match(&result) {
                        // Function is called with namespace prefix
                        if !func.is_public {
                            // Non-public function called from outside - error!
                            return Err(TranspileError::TransformError(format!(
                                "Error: function '{}' is private in namespace '{}'\n\
                                 Help: remove 'public' keyword from function definition to make it private,\n\
                                 or call it from within the same namespace.",
                                func.name, ns
                            )));
                        } else {
                            // Public function - replace ns.funcName( with funcName(
                            let call_pattern = format!(r"{}\.{}", regex::escape(ns), regex::escape(&func.name));
                            if let Ok(call_re) = Regex::new(&call_pattern) {
                                result = call_re
                                    .replace_all(&result, &func.name)
                                    .to_string();
                            }
                        }
                    }
                }
            }
        }

        // Phase 3.7: Detect function name conflicts across namespaces
        // Build a map of function name -> list of namespaces
        let mut func_namespaces: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
        for funcs in registry.functions.values() {
            for func in funcs {
                func_namespaces
                    .entry(func.name.clone())
                    .or_insert_with(Vec::new)
                    .push(func.namespace.clone());
            }
        }
        
        // Check for conflicts (same function name in multiple namespaces)
        for (func_name, namespaces) in &func_namespaces {
            if namespaces.len() > 1 {
                // Check if this function is called in the code
                let pattern = format!(r"(?<![.\w]){}\s*\(", regex::escape(func_name));
                if let Ok(re) = Regex::new(&pattern) {
                    if re.is_match(&result) {
                        // Function is called but exists in multiple namespaces - conflict!
                        return Err(TranspileError::TransformError(format!(
                            "Error: ambiguous function call '{}'\n\
                             Found in multiple namespaces: {}\n\
                             Help: use explicit namespace prefix, e.g., {}.{}(...)",
                            func_name,
                            namespaces.join(", "),
                            namespaces[0], func_name
                        )));
                    }
                }
            }
        }

        Ok(result)
    }

    /// V0.6: Transform interface definitions to Rust traits
    /// interface Shape { public f64 area(); } -> trait Shape { fn area(&self) -> f64; }
    /// r44 形状接口(2026-09-28 wood 决议): 接口统一为形状形态——参数一律无
    /// 类型(填空), 返回仅 void 或缺省(待填), 接口内禁止具体类型(否则报错
    /// 教学)。转译为关联类型 trait; 无填空接口等价于普通 trait。
    fn transform_interface_definitions(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        // Match interface definition
        // [public] interface Name { method declarations }
        // Fix: support public interface (2026-10-10)
        let re = Regex::new(r"(?m)^\s*(?:public\s+)?interface\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*\{([^}]+)\}")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        // Manual build (not replace_all) so r44 teaching errors propagate.
        let mut out = String::with_capacity(source.len() + 256);
        let mut last = 0usize;
        for caps in re.captures_iter(source) {
            let whole = caps.get(0).unwrap();
            out.push_str(&source[last..whole.start()]);
            let interface_name = &caps[1];
            let body = &caps[2];

            // Parse shape first: concrete types inside an interface are a
            // hard, teaching-oriented error (r44 core classification law).
            let shape = self.parse_interface_shape(interface_name, body, source)?;
            let trait_body = self.shape_to_trait(&shape);

            out.push_str(&format!("trait {} {{{}}}\n", interface_name, trait_body));
            last = whole.end();
        }
        out.push_str(&source[last..]);

        Ok(out)
    }

    /// r45: interface-typed variables (dynamic dispatch), phase 1.
    ///
    /// `Printer(String) p = new TextPrinter();` becomes
    /// `let mut p: Box<dyn Printer<Content = String>> = Box::new(TextPrinter::new());`
    ///
    /// Declared blanks must match the implementor's fill, in interface blank
    /// declaration order (r44 machinery reused). `new InterfaceName(...)` is a
    /// hard, teaching-oriented error. Runs BEFORE Rule 9 (variable
    /// declarations) so the paren form is claimed first.
    fn transform_interface_variable_declarations(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        // Collect interface shapes: name -> assoc list in declaration order.
        let iface_re = Regex::new(r"(?s)interface\s+(\w+)\s*\{(.*?)\}")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        let mut shapes: HashMap<String, Vec<String>> = HashMap::new();
        for caps in iface_re.captures_iter(source) {
            let shape = self.parse_interface_shape(&caps[1], &caps[2], source)?;
            shapes.insert(caps[1].to_string(), shape.assoc_names);
        }
        if shapes.is_empty() {
            return Ok(source.to_string());
        }

        // Fix: support both `Iface(T) var = new Impl();` and `Iface var = new Impl();`
        let decl_re = Regex::new(r"\b([A-Z]\w*)\s*(?:\(([^)]*)\))?\s+([a-zA-Z_]\w*)\s*=\s*new\s+([A-Z]\w*)\s*\(([^)]*)\)\s*;")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        // r45 phase 2: functions returning an interface
        // (`Printer(String) makePrinter() {`) — calls to them may be
        // assigned to interface variables without `new`.
        // Fix B12 (2026-10-10): support both `Iface(Type) func(..)` and `Iface func(..)`
        // (bare interface name without type parameters).
        let ret_iface_re = Regex::new(r"(?m)^\s*(?:pub|public\s+)?([A-Z]\w*)\s*(?:\(([^)]*)\))?\s+([a-zA-Z_]\w*)\s*\(([^)]*)\)\s*\{")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        let mut iface_returning_funcs: HashMap<String, (String, Vec<String>)> = HashMap::new();
        for caps in ret_iface_re.captures_iter(source) {
            if !shapes.contains_key(&caps[1]) {
                continue;
            }
            // Fix B12 (2026-10-10): handle optional (Type) — when absent, infer from interface
            let blanks: Vec<String> = match caps.get(2) {
                Some(m) => m.as_str()
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect(),
                None => {
                    // No explicit (Type) — use interface's assoc names as defaults
                    shapes[&caps[1]].clone()
                }
            };
            let assoc_list = &shapes[&caps[1]];
            if blanks.len() != assoc_list.len() {
                return Err(TranspileError::TransformError(format!(
                    "interface `{}` has {} blank(s) ({}), but function `{}` returns {} type(s) (r45)",
                    &caps[1], assoc_list.len(), assoc_list.join(", "),
                    &caps[3], blanks.len()
                )));
            }
            iface_returning_funcs
                .insert(caps[3].to_string(), (caps[1].to_string(), blanks));
        }

        // Manual iteration so r45 teaching errors propagate (replace_all
        // closures cannot return Result — same lesson as r44).
        let mut result = String::with_capacity(source.len());
        let mut last = 0;
        // Track declared interface vars for the reassignment pass below:
        // var name -> (interface name, declared blanks)
        let mut iface_vars: HashMap<String, (String, Vec<String>)> = HashMap::new();
        for caps in decl_re.captures_iter(source) {
            let m = caps.get(0).unwrap();
            result.push_str(&source[last..m.start()]);
            last = m.end();

            let iface_name = caps[1].to_string();
            if !shapes.contains_key(&iface_name) {
                // Not an interface declaration (some other paren form) —
                // leave untouched for downstream rules.
                result.push_str(&caps[0]);
                continue;
            }

            let declared: Vec<String> = match caps.get(2) {
                Some(m) => m.as_str()
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect(),
                None => Vec::new(),
            };
            let var_name = caps[3].to_string();
            let impl_class = caps[4].to_string();
            let ctor_args = caps[5].to_string();

            // Use case 5: instantiating an interface is a hard error.
            if shapes.contains_key(&impl_class) {
                return Err(TranspileError::TransformError(format!(
                    "interface `{}` cannot be instantiated (r45): define a class with `implements {}` and `new` that class",
                    impl_class, impl_class
                )));
            }

            // The implementor must actually implement this interface.
            let impl_re = Regex::new(&format!(
                r"class\s+{}\s+implements\s+[^{{]*\b{}",
                regex::escape(&impl_class),
                regex::escape(&iface_name)
            ))
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;
            if !impl_re.is_match(source) {
                return Err(TranspileError::TransformError(format!(
                    "class `{}` does not implement interface `{}` (r45): cannot assign to `{}(..)` variable",
                    impl_class, iface_name, iface_name
                )));
            }

            // Blank match: declared list vs implementor's inferred fill.
            // Fix: if declared is empty, infer from implementor's method signatures in Hust source.
            let assoc_list = &shapes[&iface_name];
            let declared = if declared.is_empty() {
                // Infer blanks from implementor's class methods in Hust source
                let methods = self.extract_class_methods_by_name(&impl_class, source);
                let fills = self.infer_assoc_fills(&iface_name, &methods, source);
                if fills.len() == assoc_list.len() {
                    fills.iter().map(|(_, ty)| ty.clone()).collect()
                } else {
                    declared.clone()
                }
            } else {
                declared.clone()
            };
            if declared.len() != assoc_list.len() {
                return Err(TranspileError::TransformError(format!(
                    "interface `{}` has {} blank(s) ({}), but `{}` declares {} type(s) (r45)",
                    iface_name,
                    assoc_list.len(),
                    assoc_list.join(", "),
                    var_name,
                    declared.len()
                )));
            }
            let methods = self.extract_class_methods_by_name(&impl_class, source);
            let fills = self.infer_assoc_fills(&iface_name, &methods, source);
            for (i, (assoc, filled_ty)) in fills.iter().enumerate() {
                if declared[i] != *filled_ty {
                    return Err(TranspileError::TransformError(format!(
                        "blank mismatch (r45): `{}` fills `{}` with `{}`, but variable `{}` declares `{}` (r45)",
                        impl_class, assoc, filled_ty, var_name, declared[i]
                    )));
                }
            }

            iface_vars.insert(var_name.clone(), (iface_name.clone(), declared.clone()));

            // Emit the dyn binding.
            let assoc_binds: Vec<String> = assoc_list
                .iter()
                .enumerate()
                .map(|(i, a)| format!("{} = {}", a, declared[i]))
                .collect();
            result.push_str(&format!(
                "let mut {}: Box<dyn {}<{}>> = Box::new({}::new({}));",
                var_name, iface_name, assoc_binds.join(", "), impl_class, ctor_args
            ));
        }
        result.push_str(&source[last..]);

        // Pass 1b: interface variable assigned from an interface-returning
        // function call: `Printer(String) p = makePrinter();`
        if !iface_returning_funcs.is_empty() {
            // Fix B12 (2026-10-10): support both `Iface(Type) var = func();` and `Iface var = func();`
            // Also support `obj.method()` form: `Iface var = obj.method();`
            let call_decl_re = Regex::new(r"\b([A-Z]\w*)\s*(?:\(([^)]*)\))?\s+([a-zA-Z_]\w*)\s*=\s*(?:([a-zA-Z_]\w*)\s*\.\s*)?([a-zA-Z_]\w*)\s*\(([^)]*)\)\s*;")
                .map_err(|e| TranspileError::TransformError(e.to_string()))?;
            let src1 = result;
            let mut out1 = String::with_capacity(src1.len());
            let mut last1 = 0;
            for caps in call_decl_re.captures_iter(&src1) {
                let iface_name = caps[1].to_string();
                if !shapes.contains_key(&iface_name) {
                    continue;
                }
                // Fix B12 (2026-10-10): handle optional (Type) — when absent, inherit from function return
                let declared: Vec<String> = match caps.get(2) {
                    Some(m) => m.as_str()
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect(),
                    None => {
                        // No explicit (Type) — will inherit from function return below
                        Vec::new()
                    }
                };
                let var_name = caps[3].to_string();
                // Fix B12: capture optional obj prefix (e.g., factory.create_ai)
                let obj_prefix = caps.get(4).map(|m| m.as_str().to_string());
                let func_name = caps[5].to_string();
                let call_args = caps[6].to_string();
                let Some((ret_iface, ret_blanks)) = iface_returning_funcs.get(&func_name) else {
                    continue;
                };
                // Fix B12: if declared is empty (no explicit Type), inherit from function return
                let declared = if declared.is_empty() {
                    ret_blanks.clone()
                } else {
                    declared
                };
                // Blank match: declaration vs the function's return blanks.
                if declared != *ret_blanks {
                    return Err(TranspileError::TransformError(format!(
                        "blank mismatch (r45): function `{}` returns `{}({}), but variable `{}` declares `{}({})`",
                        func_name, ret_iface, ret_blanks.join(", "),
                        var_name, iface_name, declared.join(", ")
                    )));
                }
                let m = caps.get(0).unwrap();
                out1.push_str(&src1[last1..m.start()]);
                last1 = m.end();
                let assoc_list = &shapes[&iface_name];
                let binds: Vec<String> = assoc_list
                    .iter()
                    .enumerate()
                    .map(|(i, a)| format!("{} = {}", a, declared[i]))
                    .collect();
                // Fix B12: support obj.method() call form
                let call_expr = match &obj_prefix {
                    Some(obj) => format!("{}.{}({})", obj, func_name, call_args),
                    None => format!("{}({})", func_name, call_args),
                };
                out1.push_str(&format!(
                    "let mut {}: Box<dyn {}<{}>> = {};",
                    var_name, iface_name, binds.join(", "), call_expr
                ));
                iface_vars.insert(var_name.clone(), (iface_name, declared));
            }
            out1.push_str(&src1[last1..]);
            result = out1;
        }

        // Class-variable table (var -> class) for upcasting: collect
        // `X v = new X(...);` instantiations present at this stage.
        let class_var_re = Regex::new(r"\b([A-Z]\w*)[ \t]+([a-zA-Z_][a-zA-Z0-9_]*)[ \t]*=[ \t]*new\s+")
            .unwrap();
        let mut class_vars: HashMap<String, String> = HashMap::new();
        for caps in class_var_re.captures_iter(source) {
            if !shapes.contains_key(&caps[1]) {
                class_vars.insert(caps[2].to_string(), caps[1].to_string());
            }
        }

        // Pass 1c: upcasting — an interface variable assigned from an
        // existing class variable (ownership hand-over, wood 2026-09-29):
        // `Printer(String) p = tp;` where tp is a TextPrinter.
        if !class_vars.is_empty() {
            let up_re = Regex::new(r"\b([A-Z]\w*)\s*\(([^)]*)\)[ \t]+([a-zA-Z_][a-zA-Z0-9_]*)[ \t]*=[ \t]*([a-zA-Z_][a-zA-Z0-9_]*)[ \t]*;")
                .unwrap();
            let src1c = result;
            let mut out1c = String::with_capacity(src1c.len());
            let mut last1c = 0;
            for caps in up_re.captures_iter(&src1c) {
                let iface_name = caps[1].to_string();
                if !shapes.contains_key(&iface_name) {
                    continue;
                }
                let src_var = caps[4].to_string();
                let Some(src_class) = class_vars.get(&src_var) else {
                    continue;
                };
                let declared: Vec<String> = caps[2]
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                let var_name = caps[3].to_string();
                let assoc_list = &shapes[&iface_name];
                if declared.len() != assoc_list.len() {
                    return Err(TranspileError::TransformError(format!(
                        "interface `{}` has {} blank(s) ({}), but `{}` declares {} type(s) (r45)",
                        iface_name, assoc_list.len(), assoc_list.join(", "),
                        var_name, declared.len()
                    )));
                }
                let impl_re = Regex::new(&format!(
                    r"class\s+{}\s+implements\s+[^{{]*\b{}",
                    regex::escape(src_class),
                    regex::escape(&iface_name)
                ))
                .map_err(|e| TranspileError::TransformError(e.to_string()))?;
                if !impl_re.is_match(source) {
                    return Err(TranspileError::TransformError(format!(
                        "class `{}` does not implement interface `{}` (r45): cannot hand over `{}` to `{}(..)`",
                        src_class, iface_name, src_var, iface_name
                    )));
                }
                let methods = self.extract_class_methods_by_name(src_class, source);
                let fills = self.infer_assoc_fills(&iface_name, &methods, source);
                for (i, (assoc, filled_ty)) in fills.iter().enumerate() {
                    if declared[i] != *filled_ty {
                        return Err(TranspileError::TransformError(format!(
                            "blank mismatch (r45): `{}` fills `{}` with `{}`, but variable `{}` declares `{}`",
                            src_class, assoc, filled_ty, var_name, declared[i]
                        )));
                    }
                }
                let m = caps.get(0).unwrap();
                out1c.push_str(&src1c[last1c..m.start()]);
                last1c = m.end();
                let binds: Vec<String> = assoc_list
                    .iter()
                    .enumerate()
                    .map(|(i, a)| format!("{} = {}", a, declared[i]))
                    .collect();
                out1c.push_str(&format!(
                    "let mut {}: Box<dyn {}<{}>> = Box::new({});",
                    var_name, iface_name, binds.join(", "), src_var
                ));
                iface_vars.insert(var_name.clone(), (iface_name, declared));
            }
            out1c.push_str(&src1c[last1c..]);
            result = out1c;
        }
        // `p = new FancyPrinter();` -> `p = Box::new(FancyPrinter::new());`
        // (blank match checked against the declaration).
        if !iface_vars.is_empty() {
            let reassign_re = Regex::new(r"\b([a-zA-Z_]\w*)\s*=\s*new\s+([A-Z]\w*)\s*\(([^)]*)\)\s*;")
                .map_err(|e| TranspileError::TransformError(e.to_string()))?;
            let src2 = result;
            let mut out2 = String::with_capacity(src2.len());
            let mut last2 = 0;
            for caps in reassign_re.captures_iter(&src2) {
                let var_name = &caps[1];
                let Some((iface_name, declared)) = iface_vars.get(var_name) else {
                    continue; // not an interface variable — leave for other rules
                };
                let m = caps.get(0).unwrap();
                out2.push_str(&src2[last2..m.start()]);
                last2 = m.end();

                let impl_class = caps[2].to_string();
                let ctor_args = caps[3].to_string();

                if shapes.contains_key(&impl_class) {
                    return Err(TranspileError::TransformError(format!(
                        "interface `{}` cannot be instantiated (r45): define a class with `implements {}` and `new` that class",
                        impl_class, impl_class
                    )));
                }
                let impl_re = Regex::new(&format!(
                    r"class\s+{}\s+implements\s+[^{{]*\b{}",
                    regex::escape(&impl_class),
                    regex::escape(iface_name)
                ))
                .map_err(|e| TranspileError::TransformError(e.to_string()))?;
                if !impl_re.is_match(source) {
                    return Err(TranspileError::TransformError(format!(
                        "class `{}` does not implement interface `{}` (r45)",
                        impl_class, iface_name
                    )));
                }
                let assoc_list = &shapes[iface_name];
                let methods = self.extract_class_methods_by_name(&impl_class, source);
                let fills = self.infer_assoc_fills(iface_name, &methods, source);
                for (i, (assoc, filled_ty)) in fills.iter().enumerate() {
                    if declared[i] != *filled_ty {
                        return Err(TranspileError::TransformError(format!(
                            "blank mismatch (r45): `{}` fills `{}` with `{}`, but variable `{}` declares `{}`",
                            impl_class, assoc, filled_ty, var_name, declared[i]
                        )));
                    }
                }
                let _ = assoc_list;
                out2.push_str(&format!(
                    "{} = Box::new({}::new({}));",
                    var_name, impl_class, ctor_args
                ));
            }
            out2.push_str(&src2[last2..]);
            result = out2;
        }

        Ok(result)
    }

    /// r44: parse an interface body into its shape. Any concrete (non-void)
    /// type in a parameter or return position is a hard error with guidance,
    /// per the biconditional classification law: untyped ⇔ interface.
    fn parse_interface_shape(
        &self,
        interface_name: &str,
        body: &str,
        source: &str,  // Fix B12 (2026-10-10): add source for user-defined type checking
    ) -> Result<InterfaceShape, TranspileError> {
        use regex::Regex;

        // Method decl: [public] [retType] name(params) ;
        // retType optional (blank = ShapeRet::Blank). Backtracking resolves
        // `get(index);` (no ret) vs `i32 get(index);` (concrete = error).
        let re = Regex::new(r"(?m)^\s*(?:public\s+)?(\w+\s+)?(\w+)\s*\(([^)]*)\)\s*;")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let mut assoc_names: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut methods = Vec::new();

        let mut reg_assoc = |raw: &str, assoc_names: &mut Vec<String>, seen: &mut HashSet<String>| -> String {
            let pascal = to_pascal_case(raw);
            if seen.insert(pascal.clone()) {
                assoc_names.push(pascal.clone());
            }
            pascal
        };

        for caps in re.captures_iter(body) {
            let ret_word = caps.get(1).map(|m| m.as_str().trim().to_string());
            let method_name = caps[2].to_string();
            let params_raw = caps[3].trim();

            // Return classification
            //
            // r44 铁律 (owner, 2026-10-19): a shape interface body never
            // contains type words. Everything written there is a NAME:
            //   - a word before the method name  -> return variable name
            //   - no word before the method name -> no return value
            //   - each word inside the parens    -> formal parameter name
            // So `public draw();` means "no return", while `void` and
            // `i32` are types and must never appear here.
            let ret = match ret_word.as_deref() {
                None => ShapeRet::Void,
                Some("void") => {
                    return Err(TranspileError::TransformError(format!(
                        "syntax error: interface `{}` method `{}` declares `void`. Shape interfaces never contain type words (r44): write `{}();` for a method with no return value. `void` belongs in the implementing class, not the interface.",
                        interface_name, method_name, method_name
                    )));
                }
                Some(name) => {
                    // Fix B12 (2026-10-10): use keyword table to distinguish type vs variable name.
                    // is_type_name checks: builtin types, reserved keywords, user-defined types.
                    if self.is_type_name(name, source) {
                        // Concrete type (r44 error)
                        let paren = if params_raw.is_empty() {
                            "()".to_string()
                        } else {
                            format!("({})", params_raw)
                        };
                        return Err(TranspileError::TransformError(format!(
                            "syntax error: interface `{}` method `{}` declares a concrete \
                             return type `{}`. Shape interfaces must not contain concrete \
                             types (r44): write `{} {};` (return variable name) or `{} {};` \
                             (blank return) and let each implementing class fill it in. \
                             Classes, not interfaces, own types.",
                            interface_name, method_name, name, name, method_name, method_name, paren
                        )));
                    } else {
                        // Return variable name (blank return with custom assoc name)
                        let assoc = reg_assoc(name, &mut assoc_names, &mut seen);
                        ShapeRet::Blank(assoc)
                    }
                }
            };

            // Params: each is either `type name` (concrete => error) or
            // bare `name` (blank). `void` alone (no name) = no params.
            let mut params = Vec::new();
            if !params_raw.is_empty() {
                for piece in params_raw.split(',') {
                    let piece = piece.trim();
                    if piece.is_empty() {
                        continue;
                    }
                    let words: Vec<&str> = piece.split_whitespace().collect();
                    match words.len() {
                        1 => {
                            let assoc = reg_assoc(words[0], &mut assoc_names, &mut seen);
                            params.push(ShapeParam {
                                pname: words[0].to_string(),
                                assoc: Some(assoc),
                            });
                        }
                        _ => {
                            return Err(TranspileError::TransformError(format!(
                                "syntax error: interface `{}` method `{}` parameter \
                                 `{}` declares a concrete type. Shape interfaces \
                                 must not contain concrete types (r44): write bare \
                                 parameter names, e.g. `({})` — each implementing \
                                 class fills in the types.",
                                interface_name,
                                method_name,
                                piece,
                                params
                                    .iter()
                                    .map(|p: &ShapeParam| p.pname.clone())
                                    .chain(std::iter::once(words[words.len() - 1].to_string()))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            )));
                        }
                    }
                }
            }

            methods.push(ShapeMethod {
                name: method_name.clone(),  // r73: keep author spelling
                params,
                ret,
            });
        }

        Ok(InterfaceShape {
            assoc_names,
            methods,
        })
    }

    /// r44: render a parsed shape into trait body text.
    fn shape_to_trait(&self, shape: &InterfaceShape) -> String {
        let mut out = String::new();
        for assoc in &shape.assoc_names {
            out.push_str(&format!("\n    type {};", assoc));
        }
        for m in &shape.methods {
            let mut params = String::new();
            for p in &m.params {
                params.push_str(&format!(", {}: Self::{}",
                    p.pname.clone(),  // r73: keep author spelling
                    p.assoc.as_deref().unwrap_or("()"),
                ));
            }
            let sig = match &m.ret {
                ShapeRet::Void => format!("\n    fn {}(&mut self{});", m.name, params),
                ShapeRet::Blank(a) => {
                    format!("\n    fn {}(&mut self{}) -> Self::{};", m.name, params, a)
                }
            };
            out.push_str(&sig);
        }
        if out.is_empty() {
            out
        } else {
            format!("{}\n", out)
        }
    }

    /// Transform interface method declarations to trait method signatures
    /// (legacy V0.6 signature-extraction path for delegates)
    fn transform_interface_methods(&self, body: &str) -> String {
        use regex::Regex;

        let mut result = Vec::new();

        // Match method declarations: public ReturnType methodName(params);
        let re = Regex::new(r"(?m)^\s*(public\s+)?(\w+)\s+(\w+)\s*\(([^)]*)\)\s*;").unwrap();

        for caps in re.captures_iter(body) {
            let ret_type = &caps[2];
            let method_name = &caps[3];
            let params = &caps[4];

            // Convert method name to snake_case
            let rust_method = method_name.to_string();  // r73: keep author spelling

            // Transform parameters
            let rust_params = self.transform_method_params(params);

            // Build signature WITH a fail-fast default body — an empty trait
            // impl would be an E0046 error, and a silent zero-value default
            // would hide "forgot to implement". panic body: compiles, and
            // any un-overridden call fails loudly; the class's own method
            // Pure signature (no default body) — the trait impl in the
            // class's own `impl Student for` block provides real methods
            // (all methods, visibility per two-layer model), satisfying
            // the trait without placeholders.
            // Use &mut self for all interface methods (conservative approach:
            // allows both read-only and mutable implementations)
            let sig = if ret_type == "void" {
                format!("\n    fn {}(&mut self{});", rust_method, rust_params)
            } else {
                format!("\n    fn {}(&mut self{}) -> {};", rust_method, rust_params, ret_type)
            };

            result.push(sig);
        }

        if result.is_empty() {
            String::new()
        } else {
            format!("\n    {}\n", result.join("\n    "))
        }
    }

    /// Extract nested class table from source
    /// Returns NestedClassTable with outer->inner mappings and full definitions
    fn extract_nested_class_table(&self, source: &str) -> NestedClassTable {
        use regex::Regex;
        let mut table = NestedClassTable::default();
        
        // Find all class definitions with their bodies
        // Use brace-depth matching to handle nested braces correctly
        let class_re = Regex::new(r"(?m)^\s*class\s+([A-Z][a-zA-Z0-9_]*)\s*\{").unwrap();
        
        for caps in class_re.captures_iter(source) {
            let class_name = caps[1].to_string();
            let body_start = caps.get(0).unwrap().end();
            
            // Extract body with brace matching
            let mut depth = 1;
            let mut pos = body_start;
            let bytes = source.as_bytes();
            while pos < bytes.len() && depth > 0 {
                match bytes[pos] as char {
                    '{' => depth += 1,
                    '}' => depth -= 1,
                    _ => {}
                }
                pos += 1;
            }
            
            if depth == 0 {
                let body = &source[body_start..pos - 1];
                
                // Check for nested class definitions in body
                let nested_re = Regex::new(r"(?m)^\s*class\s+([A-Z][a-zA-Z0-9_]*)\s*\{").unwrap();
                for nested_caps in nested_re.captures_iter(body) {
                    let inner_name = nested_caps[1].to_string();
                    
                    // Record nesting relationship
                    table.outer_to_inner
                        .entry(class_name.clone())
                        .or_insert_with(Vec::new)
                        .push(inner_name.clone());
                    table.inner_to_outer.insert(inner_name.clone(), class_name.clone());
                    
                    // Extract full nested class definition
                    let nested_start = nested_caps.get(0).unwrap().start();
                    let mut nested_depth = 1;
                    let mut nested_pos = nested_caps.get(0).unwrap().end();
                    let body_bytes = body.as_bytes();
                    while nested_pos < body_bytes.len() && nested_depth > 0 {
                        match body_bytes[nested_pos] as char {
                            '{' => nested_depth += 1,
                            '}' => nested_depth -= 1,
                            _ => {}
                        }
                        nested_pos += 1;
                    }
                    
                    if nested_depth == 0 {
                        let full_def = &body[nested_start..nested_pos];
                        let key = format!("{}.{}", class_name, inner_name);
                        table.nested_defs.insert(key, full_def.to_string());
                    }
                }
            }
        }
        
        table
    }

    /// V0.6: Transform class definitions to Rust struct + impl
    /// Supports nested classes using table-driven approach (类似继承表)
    fn transform_class_definitions(&self, source: &str) -> Result<String, TranspileError> {
        use regex::Regex;

        // Pre-pass: extract all class definitions with brace-depth matching.
        let class_table = self.extract_class_table(source);
        
        // Pre-pass: extract nested class table
        let nested_table = self.extract_nested_class_table(source);
        
        // Remove nested class definitions from source (they'll be generated separately)
        let mut cleaned_source = source.to_string();
        for (_key, def) in &nested_table.nested_defs {
            // Remove the nested class definition from its outer class body
            cleaned_source = cleaned_source.replace(def.as_str(), "");
        }

        // Match class definition with optional public, extends and implements
        let re = Regex::new(r"(?m)^\s*(public\s+)?class\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*(?:extends\s+(\w+))?\s*(?:implements\s+([\w,\s]+))?\s*\{([\s\S]*?)^\}")
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let mut result = re.replace_all(&cleaned_source, |caps: &regex::Captures| {
            let is_public = caps.get(1).is_some();
            let class_name = &caps[2];
            let parent_class = caps.get(3).map(|m| m.as_str());
            let interfaces = caps.get(4).map(|m| m.as_str());
            let body = &caps[5];

            // Parse class body into fields and methods
            let (fields, methods) = self.parse_class_body(body);

            // Collect all interfaces from parent chain (for auto-delegation)
            let mut all_interfaces: Vec<String> = Vec::new();
            let mut parent_chain: Vec<String> = Vec::new();
            
            if let Some(ifs) = interfaces {
                for if_name in ifs.split(',').map(|s| s.trim()) {
                    if !if_name.is_empty() {
                        all_interfaces.push(if_name.to_string());
                    }
                }
            }
            
            let mut visited: HashSet<String> = HashSet::new();
            let mut current_parent = parent_class.map(|s| s.to_string());
            while let Some(ref parent) = current_parent {
                if !visited.insert(parent.clone()) {
                    break;
                }
                parent_chain.push(parent.clone());
                if let Some(class_info) = class_table.get(parent) {
                    for if_name in &class_info.interfaces {
                        if !all_interfaces.contains(if_name) {
                            all_interfaces.push(if_name.clone());
                        }
                    }
                    current_parent = class_info.parent.clone();
                } else {
                    current_parent = None;
                }
            }

            let mut trait_methods: HashSet<String> = HashSet::new();
            let mut interface_methods_map: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
            
            for if_name in &all_interfaces {
                let t_re = Regex::new(&format!(r"(?s)trait\s+{}\s*\{{([^}}]*)\}}", if_name)).expect("static regex");
                if let Some(tc) = t_re.captures(source) {
                    let f_re = Regex::new(r"fn\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*\(").expect("static regex");
                    let mut methods_in_iface: Vec<String> = Vec::new();
                    for f in f_re.captures_iter(&tc[1]) {
                        trait_methods.insert(f[1].to_string());
                        methods_in_iface.push(f[1].to_string());
                    }
                    interface_methods_map.insert(if_name.clone(), methods_in_iface);
                }
            }

            // Generate struct with visibility
            let struct_def = self.generate_struct(class_name, &fields, parent_class, is_public);

            // Generate impl block
            let impl_def = self.generate_impl_with_delegation(
                class_name,
                &methods,
                parent_class,
                interfaces,
                &trait_methods,
                &parent_chain,
                &interface_methods_map,
                &class_table,
                source,
            );

            format!("{}\n{}", struct_def, impl_def)
        }).to_string();

        // Generate nested class definitions (flat Outer_Inner structs)
        if !nested_table.nested_defs.is_empty() {
            result.push_str("\n\n// Nested classes (flattened)\n");
            for (key, def) in &nested_table.nested_defs {
                // key is "Outer.Inner", convert to "Outer_Inner"
                let flat_name = key.replace('.', "_");
                let nested_code = self.generate_flat_nested_class(&flat_name, def);
                result.push_str(&nested_code);
                result.push('\n');
            }
        }

        Ok(result)
    }

    /// Generate flat nested class definition
    fn generate_flat_nested_class(&self, flat_name: &str, class_def: &str) -> String {
        // Extract body from class definition
        let body_start = class_def.find('{').unwrap_or(0) + 1;
        let body_end = class_def.rfind('}').unwrap_or(class_def.len());
        let body = &class_def[body_start..body_end];
        
        // Parse fields and methods
        let (fields, methods) = self.parse_class_body(body);
        
        // Generate struct
        // Fix B8: arrays longer than 32 elements have no std Default impl, so
        // the derive would fail. Field types are already in Rust form here
        // ([i32; 100]), so the Hust form (i32[100]) is checked as a fallback.
        let has_large_array = fields.iter().any(|f| {
            let re_rust = regex::Regex::new(r"\[\w+;\s*(\d+)\]").unwrap();
            if let Some(cap) = re_rust.captures(&f.type_name) {
                let size: usize = cap[1].parse().unwrap_or(0);
                return size > 32;
            }
            let re_hust = regex::Regex::new(r"\[(\d+)\]").unwrap();
            if let Some(cap) = re_hust.captures(&f.type_name) {
                let size: usize = cap[1].parse().unwrap_or(0);
                return size > 32;
            }
            false
        });
        
        let mut result = if has_large_array {
            // For large arrays, don't derive Default, implement it manually
            format!("#[derive(Clone)]\nstruct {} {{", flat_name)
        } else {
            format!("#[derive(Default, Clone)]\nstruct {} {{", flat_name)
        };
        
        for field in &fields {
            let rust_field = field.name.clone();  // r73: keep author spelling
            result.push_str(format!("\n    {}: {},", rust_field, field.type_name).as_str());
        }
        result.push_str("\n}\n");
        
        // Fix B8: manually implement Default for structs with large arrays
        if has_large_array {
            result.push_str(format!("impl Default for {} {{", flat_name).as_str());
            result.push_str("\n    fn default() -> Self {");
            result.push_str("\n        Self {");
            for field in &fields {
                let rust_field = field.name.clone();  // r73: keep author spelling
                // [i32; 100] is a type; the value is [0; 100].
                let re = regex::Regex::new(r"\[\w+;\s*(\d+)\]").unwrap();
                let default_value = if let Some(cap) = re.captures(&field.type_name) {
                    format!("[0; {}]", &cap[1])
                } else {
                    "Default::default()".to_string()
                };
                result.push_str(format!("\n            {}: {},", rust_field, default_value).as_str());
            }
            result.push_str("\n        }");
            result.push_str("\n    }");
            result.push_str("\n}\n");
        }
        
        // Generate impl block
        result.push_str(format!("impl {} {{", flat_name).as_str());
        // Implicit empty ctor — same rule as generate_inherent_impl
        // (2026-09-29): no user ctor => implicit new() = Self::default()
        let mut has_ctor = false;
        for method in &methods {
            let visibility = match method.visibility {
                Visibility::Public => "pub ",
                Visibility::Private => "",
            };
            
            // Constructor support (2026-09-29, found by nested_class_test):
            // nested-class ctors were emitted as regular methods
            // (`fn Inner(&self) -> Self`), so `Outer_Inner::new()` did not
            // exist. Mirror the top-level ctor path (generate_inherent_impl).
            if method.ret_type == "Self" {
                has_ctor = true;
                let new_params = self.transform_params(&method.params);
                let sig = if new_params.is_empty() {
                    format!("\n    {}fn new() -> Self {{", visibility)
                } else {
                    format!("\n    {}fn new({}) -> Self {{", visibility, new_params)
                };
                result.push_str(&sig);
                // Collect field assignments: self.field = value;
                // Anything else in the body (array element writes, method
                // calls, ...) becomes an "other statement" that runs against
                // a bound `obj`, so it is not silently dropped.
                let mut field_assignments = Vec::new();
                let mut other_statements: Vec<String> = Vec::new();
                if let Some(ref body) = method.body {
                    let body_content = body.trim_start_matches('{').trim_end_matches('}');
                    let assign_re = regex::Regex::new(r"(?:self|this)\.(\w+)\s*=\s*([^;]+);").unwrap();
                    let mut last_end = 0usize;
                    for cap in assign_re.captures_iter(body_content) {
                        let whole = cap.get(0).unwrap();
                        // Text between the previous assignment and this one.
                        if whole.start() > last_end {
                            let stmt = body_content[last_end..whole.start()].trim();
                            if !stmt.is_empty() && stmt != ";" {
                                other_statements.push(stmt.to_string());
                            }
                        }
                        last_end = whole.end();

                        let field_name = &cap[1];
                        let mut value = cap[2].trim().to_string();
                        // self.method() in the value cannot live inside a
                        // struct literal; run the whole statement afterwards.
                        if value.contains("self.") || value.contains("this.") {
                            other_statements.push(whole.as_str().to_string());
                            continue;
                        }
                        if value.starts_with('{') && value.ends_with('}') {
                            value = format!("[{}]", &value[1..value.len()-1]);
                        } else if value.starts_with('"') && value.ends_with('"') && value.len() >= 2 {
                            // same convention as the top-level ctor path
                            value = format!("{}.to_string()", value);
                        } else if value.starts_with("new ") && value.contains("[") {
                            // Fix B7: new i32[0] -> Vec::new(), new i32[5] -> vec![0; 5]
                            let re = regex::Regex::new(r"new\s+(\w+)\[(\d*)\]").unwrap();
                            if let Some(cap) = re.captures(&value) {
                                let elem_type = cap[1].to_string();
                                let size = cap[2].to_string();
                                if size.is_empty() || size == "0" {
                                    value = format!("Vec::<{}>::new()", elem_type);
                                } else {
                                    value = format!("vec![{}; {}]", elem_type, size);
                                }
                            }
                        }
                        field_assignments.push(format!("{}: {}", field_name, value));
                    }
                    if last_end < body_content.len() {
                        let stmt = body_content[last_end..].trim();
                        if !stmt.is_empty() && stmt != ";" {
                            other_statements.push(stmt.to_string());
                        }
                    }
                }
                other_statements.retain(|stmt| !stmt.contains("super("));
                // Fix B7: replace any remaining new i32[N] patterns in field assignments
                let field_assignments: Vec<String> = field_assignments
                    .iter()
                    .map(|fa| {
                        let re = regex::Regex::new(r"new\s+(\w+)\[(\d*)\]").unwrap();
                        re.replace_all(fa, |caps: &regex::Captures| {
                            let elem_type = &caps[1];
                            let size = &caps[2];
                            if size.is_empty() || size == "0" {
                                format!("Vec::<{}>::new()", elem_type)
                            } else {
                                format!("vec![{}; {}]", elem_type, size)
                            }
                        }).to_string()
                    })
                    .collect();
                let has_other = !other_statements.is_empty();
                if has_other {
                    result.push_str("\n        let mut obj = ");
                }
                if field_assignments.is_empty() {
                    result.push_str("\n        Self::default()");
                } else {
                    result.push_str(&format!(
                        "\n        Self {{ {}, ..Default::default() }}",
                        field_assignments.join(", ")
                    ));
                }
                if has_other {
                    result.push(';');
                    for stmt in &other_statements {
                        let rewritten = stmt.replace("self.", "obj.").replace("this.", "obj.");
                        result.push_str(&format!("\n        {}", rewritten));
                    }
                    result.push_str("\n        obj");
                }
                result.push_str("\n    }");
                continue;
            }
            
            // Add &self parameter for methods (Hust methods are instance methods by default)
            // Nested methods used to copy method.params verbatim, so `i32 i`
            // reached rustc as-is; run the same parameter transform as the
            // top-level path.
            let rust_params = self.transform_params(&method.params);
            let params_with_self = if rust_params.is_empty() {
                "&self".to_string()
            } else {
                format!("&self, {}", rust_params)
            };
            
            if method.ret_type == "void" || method.ret_type.is_empty() {
                result.push_str(format!("\n    {}fn {}({}) {{", visibility, method.name, params_with_self).as_str());
            } else {
                result.push_str(format!("\n    {}fn {}({}) -> {} {{", visibility, method.name, params_with_self, method.ret_type).as_str());
            }
            
            if let Some(body) = &method.body {
                // B22 (2026-10-19): nested-class methods bypassed the
                // this -> self rewrite, so `this.field` leaked into the
                // generated Rust of flat Outer_Inner impls (E0425).
                // Run the same transform used by top-level class methods.
                let transformed = self.transform_self_references(body);
                for line in transformed.lines() {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        result.push_str(format!("\n        {}", trimmed).as_str());
                    }
                }
            }
            
            result.push_str("\n    }");
        }
        if !has_ctor {
            result.push_str("\n    pub fn new() -> Self {\n        Self::default()\n    }");
        }
        result.push_str("\n}\n");
        
        result
    }

    /// Pre-parse all class definitions in source.
    /// Returns a HashMap: class_name -> ClassInfo { parent, interfaces }
    /// Uses brace-depth matching to correctly handle nested braces in class bodies.
    /// Skips nested classes (those inside other classes) - they are handled separately.
    fn extract_class_table(&self, source: &str) -> std::collections::HashMap<String, ClassInfo> {
        use regex::Regex;
        let mut table = std::collections::HashMap::new();
        
        // First, get nested class table to know which classes are nested
        let nested_table = self.extract_nested_class_table(source);
        let nested_classes: std::collections::HashSet<String> = nested_table.inner_to_outer.keys().cloned().collect();
        
        // Match class header: class Name [extends Parent] [implements I1, I2...] {
        let header_re = Regex::new(
            r"(?m)^\s*class\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*(?:extends\s+(\w+))?\s*(?:implements\s+([\w,\s]+))?\s*\{"
        ).expect("static regex");
        
        for caps in header_re.captures_iter(source) {
            let class_name = caps[1].to_string();
            
            // Skip nested classes - they are handled by nested class table
            if nested_classes.contains(&class_name) {
                continue;
            }
            
            let parent = caps.get(2).map(|m| m.as_str().to_string());
            let interfaces: Vec<String> = caps.get(3)
                .map(|m| m.as_str().split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect())
                .unwrap_or_default();
            
            table.insert(class_name, ClassInfo { parent, interfaces });
        }
        
        table
    }

    /// Parse class body into fields and methods (rewritten 2026.09.18)
    /// Method bodies are extracted with brace-depth matching — the old
    /// `[^{}]*` pattern broke on nested blocks (if/for inside methods),
    /// leaking method fragments into field parsing (`avg: return`).
    fn parse_class_body(&self, body: &str) -> (Vec<ClassField>, Vec<ClassMethod>) {
        let mut fields = Vec::new();
        let mut methods = Vec::new();

        use regex::Regex;

        // Method signature start: [public] [readonly] [Type] name ( ... ) {
        // (brace-depth-aware body extraction — methods may contain nested
        //  if/for blocks, which the old [^{}]* pattern could not handle)
        // Supports constructors: public ClassName(...) with no return type
        // Constructor: public ClassName(...) - no return type
        // Regular method: [public] [readonly] ReturnType name(...)
        // V0.2.6: added readonly modifier support
        // B46: the return type may carry array dimensions (`i32[169] make()`,
        // `i32[] make()`). Without the bracket group the scanner could not
        // find the signature at all, so the method never reached
        // parse_method and vanished from the generated impl block.
        let sig_re = Regex::new(
            r"(?s)(public\s+)?(readonly\s+)?(?:(\w+)((?:\[[a-zA-Z0-9_]*\])*)\s+)?([a-zA-Z_]\w*)\s*\(([^)]*)\)\s*\{",
        )
        .unwrap();

        // 1. locate method spans (signature start + brace-matched body end)
        let mut spans: Vec<(usize, usize)> = Vec::new();
        let mut pos = 0usize;
        while let Some(m) = sig_re.find_at(body, pos) {
            let mut depth = 1usize;
            let mut p = m.end();
            let mut in_string = false;
            while p < body.len() {
                let c = body.as_bytes()[p] as char;
                if in_string {
                    if c == '\\' {
                        p += 1;
                        continue;
                    }
                    if c == '"' {
                        in_string = false;
                    }
                } else {
                    match c {
                        '"' => in_string = true,
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                p += 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                p += 1;
            }
            spans.push((m.start(), p));
            pos = p;
        }

        // 2. methods: parse each span
        for (s, e) in &spans {
            if let Some(method) = self.parse_method(&body[*s..*e]) {
                methods.push(method);
            }
        }

        // 3. fields: non-method text, line by line (skip blanks/comments)
        let mut last = 0usize;
        let mut gaps = String::new();
        for (s, e) in &spans {
            gaps.push_str(&body[last..*s]);
            last = *e;
        }
        gaps.push_str(&body[last..]);
        for line in gaps.lines() {
            let t = line.trim();
            if t.is_empty() || t.starts_with("//") || t.starts_with("/*") {
                continue;
            }
            if let Some(field) = self.parse_field(line) {
                fields.push(field);
            }
        }

        (fields, methods)
    }

    /// Parse a field declaration
    fn parse_field(&self, line: &str) -> Option<ClassField> {
        // Pattern: [visibility] Type name;
        let parts: Vec<&str> = line.split_whitespace().collect();

        let mut idx = 0;
        let visibility = if parts.get(idx) == Some(&"public") {
            idx += 1;
            Visibility::Public
        } else {
            Visibility::Private
        };

        if parts.len() < idx + 2 {
            return None;
        }

        let type_name = parts[idx];
        let field_name = parts[idx + 1].trim_end_matches(";");

        // Guard: a Rust/Hust keyword misparsed as a type (method-extraction
        // fallback safety — e.g. `return avg;` -> type `return` name `avg`)
        const NOT_TYPES: &[&str] = &[
            "return", "if", "else", "for", "while", "let", "fn", "match", "true", "false",
            "println", "print", "self", "break", "continue", "pub", "public",
        ];
        if NOT_TYPES.contains(&type_name) {
            return None;
        }

        Some(ClassField {
            name: field_name.to_string(),
            // C-style array field type (i32[5]) -> Rust form ([i32; 5])
            type_name: self.c_array_type_to_rust(type_name),
            visibility,
        })
    }

    /// Parse a method declaration (supports multi-line with (?s))
    /// Body capture is greedy to the span's final `}` — the span from
    /// parse_class_body is brace-matched, so its last `}` closes the method.
    /// Supports constructors: public ClassName(...) with no return type
    fn parse_method(&self, text: &str) -> Option<ClassMethod> {
        use regex::Regex;

        // First, try to match constructor: public ClassName(params) { body }
        // Constructor has no return type, just ClassName(params)
        let ctor_re = Regex::new(r"(?s)^\s*public\s+([A-Z]\w*)\s*\(([^)]*)\)\s*(\{.*\})?").unwrap();
        
        if let Some(caps) = ctor_re.captures(text) {
            // This is a constructor
            let name = caps[1].to_string();
            let params = caps[2].to_string();
            let body = caps.get(3).map(|m| m.as_str().to_string());
            
            return Some(ClassMethod {
                name,
                ret_type: "Self".to_string(),
                params,
                body,
                visibility: Visibility::Public,
                is_readonly: false,  // V0.2.6: constructors are never readonly
            });
        }

        // Regular method: [public] [readonly] ReturnType name(params) { body }
        // V0.2.6: support readonly method modifier
        // Fixed: more flexible whitespace handling
        // B45: the return type may carry array dimensions (`i32[169] m()`,
        // `i32[] m()`). Without the bracket group the whole pattern failed
        // to match and the method was silently dropped from the class.
        let re =
            Regex::new(r"(?s)^\s*(public)?\s*(readonly)?\s*(\w+)((?:\[[a-zA-Z0-9_]*\])*)\s+([a-zA-Z_]\w*)\s*\(([^)]*)\)\s*(\{.*\})?").unwrap();

        let caps = re.captures(text)?;

        let is_public = caps.get(1).is_some();
        let is_readonly = caps.get(2).is_some();  // V0.2.6: readonly modifier
        let ret_base = caps[3].to_string();
        let ret_dims = caps[4].to_string();
        let ret_type = if ret_dims.is_empty() {
            ret_base
        } else {
            self.c_array_type_to_rust(&format!("{}{}", ret_base, ret_dims))
        };
        let name = caps[5].to_string();
        let params = caps[6].to_string();
        let body = caps.get(7).map(|m| m.as_str().to_string());

        Some(ClassMethod {
            name,
            ret_type,
            params,
            body,
            visibility: if is_public {
                Visibility::Public
            } else {
                Visibility::Private
            },
            is_readonly,  // V0.2.6: readonly method modifier
        })
    }

    /// Generate Rust struct from class fields
    fn generate_struct(
        &self,
        class_name: &str,
        fields: &[ClassField],
        parent_class: Option<&str>,
        is_public: bool,
    ) -> String {
        // Add derive macros for Default
        let visibility = if is_public { "pub " } else { "" };
        // Fix B8: arrays longer than 32 elements have no std Default impl, so
        // the derive would fail (E0277). Supports both Hust format (i32[169])
        // and Rust format ([i32; 169]).
        let has_large_array = fields.iter().any(|f| {
            // Try Rust format: [elem; size]
            let re_rust = regex::Regex::new(r"\[\w+;\s*(\d+)\]").unwrap();
            if let Some(cap) = re_rust.captures(&f.type_name) {
                let size: usize = cap[1].parse().unwrap_or(0);
                return size > 32;
            }
            // Try Hust format: type[size]
            let re_hust = regex::Regex::new(r"\[(\d+)\]").unwrap();
            if let Some(cap) = re_hust.captures(&f.type_name) {
                let size: usize = cap[1].parse().unwrap_or(0);
                return size > 32;
            }
            false
        });
        
        let visibility = if is_public { "pub " } else { "" };
        let mut result = if has_large_array {
            format!("#[derive(Clone)]\n{}struct {} {{", visibility, class_name)
        } else {
            format!("#[derive(Default, Clone)]\n{}struct {} {{", visibility, class_name)
        };

        // Fix B8: manually implement Default for structs with large arrays
        // This is added AFTER the struct declaration is complete
        
        // If has parent, include parent as field
        // Field name preserves the class name as written (case-sensitive,
        // owner decision 2026.09.22: respect author's naming, no forced
        // snake_case conversion)
        if let Some(parent) = parent_class {
            result.push_str(format!("\n    {}: {},", parent, parent).as_str());
        }

        // Add own fields with visibility
        for field in fields {
            let rust_field = field.name.clone();  // r73: keep author spelling
            let field_vis = match field.visibility {
                Visibility::Public => "pub ",
                Visibility::Private => "",
            };
            // Fix B7: convert dynamic array types (i32[], etc.) to Vec<T>
            let rust_type = if field.type_name.ends_with("[]") {
                let elem_type = &field.type_name[..field.type_name.len() - 2];
                format!("Vec<{}>", elem_type)
            } else {
                field.type_name.clone()
            };
            result.push_str(format!("\n    {}{}: {},", field_vis, rust_field, rust_type).as_str());
        }

        result.push_str("\n}\n");
        
        // Fix B8: manually implement Default for structs with large arrays
        if has_large_array {
            result.push_str(format!("impl Default for {} {{", class_name).as_str());
            result.push_str("\n    fn default() -> Self {");
            result.push_str("\n        Self {");
            for field in fields {
                let rust_field = field.name.clone();  // r73: keep author spelling
                // For array types like [i32; 169], generate [0; 169] as value
                let re = regex::Regex::new(r"\[(\w+);\s*(\d+)\]").unwrap();
                let default_value = if let Some(cap) = re.captures(&field.type_name) {
                    let size = &cap[2];
                    format!("[0; {}]", size)
                } else {
                    "Default::default()".to_string()
                };
                result.push_str(format!("\n            {}: {},", rust_field, default_value).as_str());
            }
            result.push_str("\n        }");
            result.push_str("\n    }");
            result.push_str("\n}\n");
        }
        
        result
    }

    /// Generate impl block with auto-delegation for inherited interfaces.
    /// When class C extends B extends A, and A implements IA, B implements IB,
    /// C must automatically implement IA and IB via delegation to parent.
    fn generate_impl_with_delegation(
        &self,
        class_name: &str,
        methods: &[ClassMethod],
        parent_class: Option<&str>,
        interfaces: Option<&str>,
        trait_methods: &HashSet<String>,
        parent_chain: &[String],
        interface_methods_map: &std::collections::HashMap<String, Vec<String>>,
        class_table: &std::collections::HashMap<String, ClassInfo>,
        source: &str,  // Add source for method signature extraction
    ) -> String {
        let mut result = String::new();

        // Separate interfaces: own vs inherited from parent chain
        let own_interfaces: Vec<String> = interfaces
            .map(|s| s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect())
            .unwrap_or_default();
        
        let inherited_interfaces: Vec<String> = interface_methods_map
            .keys()
            .filter(|k| !own_interfaces.contains(k))
            .cloned()
            .collect();

        // Generate trait implementations for own interfaces (normal)
        for if_name in &own_interfaces {
            let trait_impl =
                self.generate_trait_impl(class_name, if_name, methods, trait_methods, source);
            result.push_str(&trait_impl);
        }

        // Generate trait implementations for inherited interfaces (auto-delegation)
        for if_name in &inherited_interfaces {
            let delegate_impl = self.generate_delegate_trait_impl(
                class_name,
                if_name,
                parent_class,
                parent_chain,
                &interface_methods_map[if_name],
                class_table,
                source,  // Pass source for method signature extraction
            );
            result.push_str(&delegate_impl);
        }

        // Generate inherent impl block for class methods
        let inherent_impl = self.generate_inherent_impl(class_name, methods, class_table, source);
        result.push_str(&inherent_impl);

        result
    }

    /// Generate a trait impl that delegates all methods to the parent class.
    /// For class C extends B extends A:
    /// - If B implements the interface: self.b.method()
    /// - If only A implements it: self.b.a.method()
    fn generate_delegate_trait_impl(
        &self,
        class_name: &str,
        interface_name: &str,
        parent_class: Option<&str>,
        parent_chain: &[String],
        method_names: &[String],
        class_table: &std::collections::HashMap<String, ClassInfo>,
        source: &str,  // Add source to extract method signatures
    ) -> String {
        let mut result = format!("impl {} for {} {{\n", interface_name, class_name);

        // Find which parent in the chain implements this interface
        let mut delegation_path = String::new();
        let mut found = false;
        // r44: remember the ancestor that actually implements the interface —
        // its method signatures fill the assoc types of this delegate impl.
        let mut implementing_ancestor: Option<String> = None;
        
        if let Some(parent) = parent_class {
            // Check immediate parent first
            let parent_implements = self.class_implements_interface(parent, interface_name, class_table);
            if parent_implements {
                delegation_path = format!("self.{}", parent);
                implementing_ancestor = Some(parent.to_string());
                found = true;
            } else {
                // Check grandparents (cycle-safe)
                let mut visited: HashSet<String> = HashSet::new();
                visited.insert(parent.to_string());
                let mut path = format!("self.{}", parent);
                for ancestor in parent_chain.iter().skip(1) {
                    if !visited.insert(ancestor.clone()) {
                        break; // Cycle detected
                    }
                    path.push_str(format!(".{}", ancestor).as_str());
                    if self.class_implements_interface(ancestor, interface_name, class_table) {
                        delegation_path = path;
                        implementing_ancestor = Some(ancestor.clone());
                        found = true;
                        break;
                    }
                }
            }
        }
        
        if !found {
            // Fallback: use immediate parent
            if let Some(parent) = parent_class {
                delegation_path = format!("self.{}", parent);
            } else {
                delegation_path = "self".to_string();
            }
        }

        // r44: fill assoc types from the implementing ancestor's signatures
        if let Some(ref ancestor) = implementing_ancestor {
            let ancestor_methods = self.extract_class_methods_by_name(ancestor, source);
            for (assoc, ty) in self.infer_assoc_fills(interface_name, &ancestor_methods, source) {
                result.push_str(&format!("\n    type {} = {};", assoc, ty));
            }
        }

        for method_name in method_names {
            // Extract method signature from interface definition
            let sig_re = regex::Regex::new(&format!(
                r"fn\s+{}\s*\(([^)]*)\)",
                regex::escape(method_name)
            )).unwrap();
            
            let params = if let Some(caps) = sig_re.captures(source) {
                caps[1].to_string()
            } else {
                String::new()
            };
            
            // Remove &mut self / &self from params (it's already in the signature)
            let params_clean = params
                .replace("&mut self", "")
                .replace("&self", "")
                .trim()
                .trim_start_matches(',')
                .trim()
                .to_string();
            
            // Build parameter list for delegation (pass through all params)
            let param_names: Vec<String> = params_clean
                .split(',')
                .filter_map(|p| {
                    let p = p.trim();
                    if p.is_empty() { return None; }
                    // Extract parameter name (format: "type name" or "name")
                    // Handle both "factor: i32" (Rust style) and "i32 factor" (C style)
                    let parts: Vec<&str> = p.split_whitespace().collect();
                    if parts.len() >= 2 {
                        // Check if first part ends with ':' (Rust style: "factor: i32")
                        if parts[0].ends_with(':') {
                            // Rust style: "factor: i32" -> extract "factor"
                            Some(parts[0].trim_end_matches(':').to_string())
                        } else {
                            // C style: "i32 factor" -> extract "factor" (last part)
                            Some(parts[parts.len() - 1].to_string())
                        }
                    } else {
                        // Single word, might be just name
                        Some(parts[0].to_string())
                    }
                })
                .collect();
            let param_list = param_names.join(", ");
            
            // Delegate with &mut self and pass through all parameters
            let sig_params = if params_clean.is_empty() {
                "&mut self".to_string()
            } else {
                format!("&mut self, {}", params_clean)
            };
            
            // Build delegation call - handle empty param list
            let delegation_call = if param_list.is_empty() {
                format!("{}.{}()", delegation_path, method_name)
            } else {
                format!("{}.{}({})", delegation_path, method_name, param_list)
            };
            
            result.push_str(&format!(
                "    fn {}({}) {{\n        {}\n    }}\n",
                method_name,
                sig_params,
                delegation_call
            ));
        }

        result.push_str("}\n");
        result
    }
    
    /// Check if a class implements a specific interface (using pre-parsed table)
    fn class_implements_interface(
        &self,
        class_name: &str,
        interface_name: &str,
        class_table: &std::collections::HashMap<String, ClassInfo>,
    ) -> bool {
        if let Some(info) = class_table.get(class_name) {
            return info.interfaces.iter().any(|i| i == interface_name);
        }
        false
    }

    /// Generate Rust impl block from class methods
    /// If implements interfaces, generates separate impl blocks
    fn generate_impl(
        &self,
        class_name: &str,
        methods: &[ClassMethod],
        _parent_class: Option<&str>,
        interfaces: Option<&str>,
        trait_methods: &HashSet<String>,
        class_table: &std::collections::HashMap<String, ClassInfo>,
        source: &str,
    ) -> String {
        let mut result = String::new();

        // Generate trait implementations for interfaces
        if let Some(ifs) = interfaces {
            let if_names: Vec<&str> = ifs.split(',').map(|s| s.trim()).collect();
            for if_name in if_names {
                let trait_impl =
                    self.generate_trait_impl(class_name, if_name, methods, trait_methods, source);
                result.push_str(&trait_impl);
            }
        }

        // Generate inherent impl block for class methods
        let inherent_impl = self.generate_inherent_impl(class_name, methods, class_table, source);
        result.push_str(&inherent_impl);

        result
    }

    /// Enforce Hust field visibility before class bodies are lowered.
    ///
    /// All fields are private by default (owner decision 2026.09.27) and Hust
    /// has no `protected`: a private field is accessible only from the class
    /// that declares it. Rust's own field privacy is module-scoped, so a
    /// single-crate program would otherwise allow external access silently.
    fn check_private_field_access(&self, source: &str) -> Result<(), TranspileError> {
        use regex::Regex;

        // Scan code only: a "foo.bar" inside a string literal is data.
        let segments = Self::str_scan(source);
        let mut code_bytes = source.as_bytes().to_vec();
        for seg in &segments {
            if seg.kind != SegmentKind::Code {
                for b in &mut code_bytes[seg.start..seg.end] {
                    if *b != b'\n' {
                        *b = b' ';
                    }
                }
            }
        }
        let code = String::from_utf8(code_bytes)
            .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        let class_re = Regex::new(
            r"(?m)^[ \t]*(?:public[ \t]+)?class[ \t]+([A-Za-z_]\w*)(?:[ \t]+extends[ \t]+([A-Za-z_]\w*))?[^{]*\{",
        )
        .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        // (start, end, class name) spans, used to decide "inside which class"
        // an access appears.
        let mut scopes: Vec<(usize, usize, String)> = Vec::new();
        let mut parents: HashMap<String, String> = HashMap::new();
        let mut fields: HashMap<(String, String), bool> = HashMap::new(); // (class, field) -> public?
        let mut class_names: HashSet<String> = HashSet::new();

        for caps in class_re.captures_iter(&code) {
            let whole = caps.get(0).expect("class match has a full span");
            let class_name = caps[1].to_string();
            let open = whole.end() - 1;
            let close = match_brace(source, open);
            scopes.push((whole.start(), close, class_name.clone()));
            class_names.insert(class_name.clone());
            if let Some(parent) = caps.get(2) {
                parents.insert(class_name.clone(), parent.as_str().to_string());
            }

            let body = &source[open + 1..close.saturating_sub(1).max(open + 1)];
            let (parsed_fields, _) = self.parse_class_body(body);
            for field in parsed_fields {
                fields.insert(
                    (class_name.clone(), field.name),
                    matches!(field.visibility, Visibility::Public),
                );
            }
        }

        if fields.is_empty() {
            return Ok(());
        }

        // Direct variable/parameter types: `MyClass obj = ...;`
        let var_re = Regex::new(
            r"\b([A-Z][A-Za-z0-9_]*)[ \t]+([a-z_][A-Za-z0-9_]*)[ \t]*([=;,)\n])",
        )
        .map_err(|e| TranspileError::TransformError(e.to_string()))?;
        let mut var_types: HashMap<String, String> = HashMap::new();
        for caps in var_re.captures_iter(&code) {
            if class_names.contains(&caps[1]) {
                var_types.insert(caps[2].to_string(), caps[1].to_string());
            }
        }

        let access_re = Regex::new(
            r"\b([A-Za-z_][A-Za-z0-9_]*)[ \t]*\.[ \t]*([A-Za-z_][A-Za-z0-9_]*)",
        )
        .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        for caps in access_re.captures_iter(&code) {
            let whole = caps.get(0).expect("member match has a full span");
            let receiver = &caps[1];
            let field = &caps[2];

            // Method calls are handled by method visibility rules, not here.
            if code[whole.end()..].trim_start().starts_with('(') {
                continue;
            }
            // Static/enum/class-name access is not a field access.
            if class_names.contains(receiver) {
                continue;
            }

            let current_class = scopes
                .iter()
                .filter(|(start, end, _)| whole.start() >= *start && whole.start() < *end)
                .max_by_key(|(start, _, _)| *start)
                .map(|(_, _, name)| name.clone());

            let receiver_class = if receiver == "this" || receiver == "self" {
                current_class.clone()
            } else {
                var_types.get(receiver).cloned()
            };
            let Some(mut class_name) = receiver_class else {
                continue;
            };

            // Walk the inheritance chain; Hust's "no protected" rule means a
            // private field stays inaccessible even in a subclass.
            let mut owner: Option<(String, bool)> = None;
            let mut seen: HashSet<String> = HashSet::new();
            loop {
                if let Some(public) = fields.get(&(class_name.clone(), field.to_string())) {
                    owner = Some((class_name.clone(), *public));
                    break;
                }
                if !seen.insert(class_name.clone()) {
                    break;
                }
                match parents.get(&class_name) {
                    Some(parent) => class_name = parent.clone(),
                    None => break,
                }
            }

            let Some((declaring_class, is_public)) = owner else {
                continue; // not a field: method / unknown member
            };
            if is_public || current_class.as_deref() == Some(declaring_class.as_str()) {
                continue;
            }

            let line = source[..whole.start()]
                .bytes()
                .filter(|b| *b == b'\n')
                .count()
                + 1;
            return Err(TranspileError::TransformError(format!(
                "line {}: private field `{}` of class `{}` cannot be accessed from outside the class\n\
                 Help: make the field `public`, add a public accessor method, or move the access into class `{}`",
                line, field, declaring_class, declaring_class
            )));
        }

        Ok(())
    }

    /// Interface implementation methods must be public (owner decision
    /// 2026.09.12): a private method implementing a public interface leaks
    /// via the trait path (reachable once the trait is imported) — Java/Go
    /// enforce the same (weaker access = compile error). Fail-fast with
    /// guidance, replacing the cryptic E0308 at the call site.
    /// Enforced at pipeline level because generate_trait_impl returns String.
    /// Method names are snake_case-normalized on both sides before matching
    /// (trait methods are already snake_case; class methods may be camelCase).
    fn check_interface_impl_visibility(&self, source: &str) -> Result<(), TranspileError> {
        use regex::Regex;

        // per class: implements list + class body
        let class_re = Regex::new(
            r"(?m)^\s*class\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*(?:extends\s+\w+)?\s*implements\s+([a-zA-Z_][a-zA-Z0-9_,\s]+)\s*\{([\s\S]*?)^\}",
        )
        .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        // class method: [public] RetType name(params) { body }
        let method_re = Regex::new(
            r"(?s)(public\s+)?(\w+)\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*\([^)]*\)\s*\{[^{}]*\}",
        )
        .map_err(|e| TranspileError::TransformError(e.to_string()))?;

        for ccaps in class_re.captures_iter(source) {
            let class_name = &ccaps[1];
            let if_names: Vec<&str> = ccaps[2].split(',').map(|s| s.trim()).collect();
            let body = &ccaps[3];

            // interface member names -> owning interface (from generated
            // trait definitions) — HashMap so the error can name the interface
            let mut if_methods: std::collections::HashMap<String, String> =
                std::collections::HashMap::new();
            for if_name in if_names {
                let t_re = Regex::new(&format!(
                    r"(?s)trait\s+{}\s*\{{([^}}]*)\}}",
                    if_name
                ))
                .map_err(|e| TranspileError::TransformError(e.to_string()))?;
                if let Some(tc) = t_re.captures(source) {
                    let f_re = Regex::new(r"fn\s+([a-zA-Z_][a-zA-Z0-9_]*)\s*\(")
                        .map_err(|e| TranspileError::TransformError(e.to_string()))?;
                    for f in f_re.captures_iter(&tc[1]) {
                        if_methods.insert(f[1].to_string(), if_name.to_string());
                    }
                }
            }

            // class methods: non-public ones implementing an interface -> error
            // (names snake_case-normalized: trait members are snake_case,
            // class methods may be camelCase — compare in one canonical form)
            for mcaps in method_re.captures_iter(body) {
                let is_public = mcaps.get(1).is_some();
                let ret_type = &mcaps[2];
                let m_rust = mcaps[3].to_string();  // r73: keep author spelling
                if !is_public {
                    if let Some(if_name) = if_methods.get(&m_rust) {
                        return Err(TranspileError::TransformError(format!(
                            "syntax error: interface method `{}` must be declared `public` — \
                             private methods cannot implement the public interface `{}` (r26/r23). \
                             Fix: `public {} {}(...);`",
                            &mcaps[3], if_name, ret_type, &mcaps[3]
                        )));
                    }
                }
            }
        }
        Ok(())
    }

    /// Generate trait implementation for an interface.
    /// Only methods that are members of this interface go into the trait
    /// impl (routing via trait_methods, 2026.09.11) — other class methods
    /// stay inherent-only (E0407 otherwise). Two-layer visibility: trait
    /// impl methods take visibility from the interface; inherent methods
    /// follow r26 (private default) and are called first by name resolution.
    fn generate_trait_impl(
        &self,
        class_name: &str,
        interface_name: &str,
        methods: &[ClassMethod],
        trait_methods: &HashSet<String>,
        source: &str,
    ) -> String {
        // r44: shape interfaces carry assoc types; fill them from this
        // class's method signatures (the class owns the types).
        let assoc_fills = self.infer_assoc_fills(interface_name, methods, source);

        let mut result = format!("impl {} for {} {{", interface_name, class_name);
        for (assoc, ty) in &assoc_fills {
            result.push_str(&format!("\n    type {} = {};", assoc, ty));
        }

        for method in methods {
            let rust_name = method.name.clone();  // r73: keep author spelling
            if !trait_methods.contains(&rust_name) {
                continue; // not an interface member: inherent-only
            }
            // NOTE: interface implementation methods must be public — this is
            // enforced at pipeline level (Rule 1.5 check_interface_impl_
            // visibility), because this function returns String (no Err path).
            let rust_params = self.transform_method_params(&method.params);

            // V0.2.6: support readonly method modifier
            // Default: &mut self (max permission)
            // readonly: &self (read-only)
            let self_param = if method.is_readonly { "&self" } else { "&mut self" };

            let sig = if method.ret_type == "void" {
                format!("\n    fn {}({}{}) {{", rust_name, self_param, rust_params)
            } else {
                format!(
                    "\n    fn {}({}{}) -> {} {{",
                    rust_name, self_param, rust_params, method.ret_type
                )
            };

            result.push_str(&sig);

            if let Some(ref body) = method.body {
                let body_content = body.trim_start_matches('{').trim_end_matches('}');
                let transformed_body = self.transform_self_references(body_content);
                result.push_str(&transformed_body);
            }

            result.push_str("\n    }");
        }

        result.push_str("\n}\n");
        result
    }

    /// r44 helper: extract a class's method list from source (by class name),
    /// used to fill delegate-impl assoc types from the implementing ancestor.
    fn extract_class_methods_by_name(&self, class_name: &str, source: &str) -> Vec<ClassMethod> {
        use regex::Regex;
        let re = Regex::new(&format!(
            r"(?m)^\s*(?:public\s+)?class\s+{}\s*(?:extends\s+\w+\s*)?(?:implements\s+[\w,\s]+)?\{{",
            regex::escape(class_name)
        ))
        .unwrap();
        if let Some(caps) = re.captures(source) {
            let body_start = caps.get(0).unwrap().end();
            let mut depth = 1;
            let mut pos = body_start;
            let bytes = source.as_bytes();
            while pos < bytes.len() && depth > 0 {
                match bytes[pos] as char {
                    '{' => depth += 1,
                    '}' => depth -= 1,
                    _ => {}
                }
                pos += 1;
            }
            if depth == 0 {
                let body = &source[body_start..pos - 1];
                return self.parse_class_body(body).1;
            }
        }
        Vec::new()
    }

    /// r44: infer assoc-type fills (`type Item = i32;`) for a class's
    /// trait impl. Shape source-of-truth is the GENERATED trait body
    /// (assoc decls + `Self::X` slots); the implementing class's method
    /// signatures provide the fills — classes own types (r44 law).
    fn infer_assoc_fills(
        &self,
        interface_name: &str,
        provider: &[ClassMethod],
        source: &str,
    ) -> Vec<(String, String)> {
        use regex::Regex;

        // The trait body (post-Rule-1) is the single source of truth.
        // (`trait` form: this runs after transform_interface_definitions.)
        // r45 callers run PRE-Rule-1 (interface form still present) — fall
        // back to deriving the trait from the interface declaration.
        let if_re = Regex::new(&format!(
            r"(?m)^\s*trait\s+{}\s*\{{([^}}]+)\}}",
            regex::escape(interface_name)
        ))
        .unwrap();
        let trait_body = match if_re.captures(source) {
            Some(c) => c[1].to_string(),
            None => {
                let iface_re = Regex::new(&format!(
                    r"(?s)interface\s+{}\s*\{{(.*?)\}}",
                    regex::escape(interface_name)
                ))
                .unwrap();
                let Some(c) = iface_re.captures(source) else {
                    return Vec::new();
                };
                let Ok(shape) = self.parse_interface_shape(interface_name, &c[1], source) else {
                    return Vec::new();
                };
                let trait_src = format!(
                    "trait {} {{{}\n}}",
                    interface_name,
                    self.shape_to_trait(&shape)
                );
                match if_re.captures(&trait_src) {
                    Some(c2) => c2[1].to_string(),
                    None => return Vec::new(),
                }
            }
        };

        // Assoc declarations: `type Item;`
        let type_re = Regex::new(r"(?m)type\s+([A-Za-z_]\w*)\s*;").unwrap();
        let assoc_names: Vec<String> = type_re
            .captures_iter(&trait_body)
            .map(|c| c[1].to_string())
            .collect();
        if assoc_names.is_empty() {
            return Vec::new();
        }

        // Method shapes: fn name(&mut self, content: Self::Content, ...)
        //                 -> Self::Get ;
        let fn_re = Regex::new(
            r"(?m)fn\s+(\w+)\s*\(([^)]*)\)\s*(?:->\s*Self::(\w+)\s*)?;",
        )
        .unwrap();
        // method -> (param name -> assoc, ret_assoc)
        let mut shape_map: HashMap<String, (HashMap<String, String>, Option<String>)> =
            HashMap::new();
        for caps in fn_re.captures_iter(&trait_body) {
            let mname = caps[1].to_string();
            let mut param_assoc: HashMap<String, String> = HashMap::new();
            for piece in caps[2].split(',') {
                let piece = piece.trim();
                if piece.is_empty() || piece == "&mut self" || piece == "&self" {
                    continue;
                }
                // `content: Self::Content`
                if let Some(idx) = piece.find(':') {
                    let pname = piece[..idx].trim().to_string();
                    let pty = piece[idx + 1..].trim();
                    if let Some(rest) = pty.strip_prefix("Self::") {
                        param_assoc.insert(pname, rest.trim().to_string());
                    }
                }
            }
            let ret_assoc = caps.get(3).map(|m| m.as_str().to_string());
            shape_map.insert(mname, (param_assoc, ret_assoc));
        }

        // Provider method table: snake_name -> (param type by name, ret_type)
        let mut provider_map: HashMap<String, (HashMap<String, String>, String)> = HashMap::new();
        for m in provider {
            let key = m.name.clone();  // r73: keep author spelling
            let mut param_types: HashMap<String, String> = HashMap::new();
            for piece in m.params.split(',') {
                let words: Vec<&str> = piece.split_whitespace().collect();
                if words.len() >= 2 {
                    let pname = words[words.len() - 1].to_string();
                    let pty = words[..words.len() - 1].join(" ");
                    param_types.insert(pname, pty);
                }
            }
            provider_map.insert(key, (param_types, m.ret_type.clone()));
        }

        // Fill each assoc in declaration order
        let mut fills: Vec<(String, String)> = Vec::new();
        for assoc in &assoc_names {
            let mut found: Option<String> = None;
            for (mname, (param_assoc, ret_assoc)) in &shape_map {
                if found.is_some() {
                    break;
                }
                if let Some((param_types, ret_type)) = provider_map.get(mname) {
                    // param blanks: match by parameter name
                    for (pname, pa) in param_assoc {
                        if pa == assoc {
                            if let Some(ty) = param_types.get(pname) {
                                found = Some(ty.clone());
                            }
                            break;
                        }
                    }
                    // return blanks: method name match
                    if found.is_none() {
                        if ret_assoc.as_deref() == Some(assoc.as_str())
                            && ret_type != "void"
                        {
                            found = Some(ret_type.clone());
                        }
                    }
                }
            }
            if let Some(ty) = found {
                fills.push((assoc.clone(), ty));
            }
            // Unresolved blanks: leave to rustc E0046 — provider missing
            // the method is already a shape-mismatch error surface.
        }
        fills
    }

    /// Generate inherent impl block (class methods)
    fn generate_inherent_impl(
        &self, 
        class_name: &str, 
        methods: &[ClassMethod],
        class_table: &std::collections::HashMap<String, ClassInfo>,
        source: &str,
    ) -> String {
        let mut result = format!("impl {} {{", class_name);
        // B28: field types of this class, parsed once and reused by every
        // method below (readonly methods need to clone non-Copy returns).
        let mut own_fields: Vec<(String, String)> = Vec::new();
        if let Some(body) = Self::find_class_body(source, class_name) {
            let (fields, _methods) = self.parse_class_body(body);
            for f in fields {
                own_fields.push((f.name, f.type_name));
            }
        }
        
        // Implicit empty constructor (2026-09-29, wood decision):
        // a class with NO user-declared constructor implicitly owns an
        // empty one, so `new X()` always works. Rule wording follows the
        // mainstream theory (empty ctor fills the user's omission, as
        // Java/C# do); implementation is a codegen-level fallback here —
        // equivalent to what an explicit empty ctor generates
        // (Self::default()). Mutual exclusion is natural: an explicit
        // ctor (ret_type == "Self") suppresses the implicit one.
        let mut has_ctor = false;

        // Build field path map for inheritance
        let field_path_map = self.build_field_path_map(class_name, class_table, source);

        for method in methods {
            let vis = match method.visibility {
                Visibility::Public => "pub ",
                Visibility::Private => "",
            };

            let rust_name = method.name.clone();  // r73: keep author spelling
            let rust_params = self.transform_method_params(&method.params);

            // needs_mut: field-WRITE detection only — `self.x =` / `self.x +=` etc.
            // (the old "contains self. && contains =" misfired on
            //  `sum += self.scores[i]`, which only READS a field)
            // Constructors always need &mut self (they initialize fields)
            // Fix B6: also detect method calls on self (self.method()) and array push
            let needs_mut = if method.ret_type == "Self" {
                true
            } else {
                method
                    .body
                    .as_ref()
                    .map(|b| {
                        // Detect field writes: self.field = value or self.field += value
                        // Pattern: self.field or this.field followed by = or +=, -=, *=, /=
                        // Also support array element assignment: self.field[index] = value
                        let field_write = regex::Regex::new(r"(?:self|this)\.\w+(?:\[[^\]]+\])*\s*(?:[-+*/])?=").unwrap().is_match(b);
                        // Fix B6: detect method calls on self: self.method(...) or this.method(...)
                        let method_call = regex::Regex::new(r"(?:self|this)\.\w+\s*\(").unwrap().is_match(b);
                        // Fix B6: detect array push on self: self.field.push(...)
                        let array_push = regex::Regex::new(r"(?:self|this)\.\w+\.push\s*\(").unwrap().is_match(b);
                        field_write || method_call || array_push
                    })
                    .unwrap_or(false)
            };
            // V0.2.6: readonly keyword support
            // Default: &mut self (max permission)
            // readonly: &self (read-only)
            let self_param = if method.is_readonly { "&self" } else { "&mut self" };

            // Constructor: generate new() method instead of method with &mut self
            if method.ret_type == "Self" {
                has_ctor = true;
                // Generate: pub fn new(params) -> Self { ... }
                let new_params = self.transform_params(&method.params);
                let sig = if new_params.is_empty() {
                    format!("\n    {}fn new() -> Self {{", vis)
                } else {
                    format!("\n    {}fn new({}) -> Self {{", vis, new_params)
                };
                result.push_str(&sig);
                
                // For constructor, we need to collect field assignments and generate Self { ... }
                let mut field_assignments = Vec::new();
                let mut other_statements = Vec::new();
                if let Some(ref body) = method.body {
                    let body_content = body.trim_start_matches('{').trim_end_matches('}');
                    // Extract field assignments: self.field = value; or this.field = value;
                    let assign_re = regex::Regex::new(r"(?:self|this)\.(\w+)\s*=\s*([^;]+);").unwrap();
                    
                    // Split body into statements by semicolons, keeping track of which are field assignments
                    let mut last_end = 0;
                    for cap in assign_re.captures_iter(body_content) {
                        let field_name = &cap[1];
                        let mut value = cap[2].trim().to_string();
                        
                        // Fix B11 (2026-10-10): if value contains self./this. method call,
                        // move to other_statements so it runs after obj is bound.
                        // Struct literal Self { field: self.method() } is invalid Rust.
                        if value.contains("self.") || value.contains("this.") {
                            let full_stmt = cap.get(0).unwrap().as_str();
                            // Track any statements before this one
                            let match_start = cap.get(0).unwrap().start();
                            if match_start > last_end {
                                let stmt = body_content[last_end..match_start].trim();
                                if !stmt.is_empty() && stmt != ";" {
                                    other_statements.push(stmt.to_string());
                                }
                            }
                            other_statements.push(full_stmt.to_string());
                            last_end = cap.get(0).unwrap().end();
                            continue;  // Skip adding to field_assignments
                        }
                        
                        // Convert Hust array literal {a, b, c} to Rust [a, b, c]
                        if value.starts_with('{') && value.ends_with('}') {
                            value = format!("[{}]", &value[1..value.len()-1]);
                        } else if value.starts_with('"') && value.ends_with('"') && value.len() >= 2 {
                            // String literal in ctor assignment: class bodies are masked
                            // from Rule 9.5 (translate_string_assign), so the .to_string()
                            // conversion must happen here. Found by ctor_init_test,
                            // 2026-09-29 (wood: "这个现在修吧").
                            value = format!("{}.to_string()", value);
                        }
                        field_assignments.push(format!("{}: {}", field_name, value));
                        
                        // Track non-assignment statements
                        let match_start = cap.get(0).unwrap().start();
                        if match_start > last_end {
                            let stmt = body_content[last_end..match_start].trim();
                            if !stmt.is_empty() && stmt != ";" {
                                other_statements.push(stmt.to_string());
                            }
                        }
                        last_end = cap.get(0).unwrap().end();
                    }
                    // Add any remaining statements after the last assignment
                    if last_end < body_content.len() {
                        let stmt = body_content[last_end..].trim();
                        if !stmt.is_empty() && stmt != ";" {
                            other_statements.push(stmt.to_string());
                        }
                    }
                    
                    // Fix super() handling (2026-10-11): remove super(...) from other_statements
                    // super() is already used above to generate Self { Parent: Parent::new(...), ... }
                    // Keeping it in other_statements causes transform_self_references to emit
                    // "// super() call removed" which breaks compilation (E0433).
                    other_statements.retain(|stmt| !stmt.contains("super("));
                }
                
                // Fix B7: replace any remaining new i32[N] patterns in field assignments
                let field_assignments: Vec<String> = field_assignments
                    .iter()
                    .map(|fa| {
                        let re = regex::Regex::new(r"new\s+(\w+)\[(\d*)\]").unwrap();
                        re.replace_all(fa, |caps: &regex::Captures| {
                            let elem_type = &caps[1];
                            let size = &caps[2];
                            if size.is_empty() || size == "0" {
                                format!("Vec::<{}>::new()", elem_type)
                            } else {
                                format!("vec![{}; {}]", elem_type, size)
                            }
                        }).to_string()
                    })
                    .collect();
                
                // super-only ctor fix (2026-09-29, found by super_string_test):
                // decide super BEFORE the empty-field shortcut — a ctor whose
                // body is only `super(...)` (no own-field assignments) must
                // still initialize the parent, not silently Self::default().
                let parent_from_table = class_table.get(class_name).and_then(|info| info.parent.clone());
                let super_args = if let Some(ref body) = method.body {
                    let super_re = regex::Regex::new(r"super\s*\(([^)]*)\)").unwrap();
                    super_re.captures(body)
                        .map(|cap| cap[1].trim().to_string())
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                // String-literal super args need .to_string() too —
                // same family as the ctor-body / call-site
                // conversions (fixed 2026-09-29). Without this,
                // `super("lit")` reaches rustc as &str vs String.
                let super_args = self.convert_string_literal_args(&super_args);
                
                // Fix A2: constructor silent statement drop (2026-10-10, wood's design)
                // Treat ctor as a plain function: bind Self to `obj`, run other statements, return obj.
                // This decouples ctor body from Rust's struct-literal syntax缝隙.
                let has_other = !other_statements.is_empty();
                
                if has_other {
                    // Bind Self { ... } to a mutable `obj` so subsequent statements can use it
                    result.push_str("\n        let mut obj = ");
                }
                
                if field_assignments.is_empty() && super_args.is_empty() {
                    result.push_str("Self::default()");
                } else {
                    // Use inheritance table to build proper nested initialization
                    if let Some(parent) = parent_from_table {
                        if super_args.is_empty() {
                            if field_assignments.is_empty() {
                                result.push_str("Self::default()");
                            } else {
                                result.push_str(&format!("Self {{ {}, ..Default::default() }}", field_assignments.join(", ")));
                            }
                        } else {
                            let fields_part = if field_assignments.is_empty() {
                                String::new()
                            } else {
                                format!("{},", field_assignments.join(",\n            "))
                            };
                            result.push_str(&format!("Self {{\n            {}: {}::new({}),\n            {}\n            ..Default::default()\n        }}", 
                                parent, parent, super_args, fields_part
                            ));
                        }
                    } else if !field_assignments.is_empty() {
                        result.push_str(&format!("Self {{ {}, ..Default::default() }}", field_assignments.join(", ")));
                    } else {
                        result.push_str("Self::default()");
                    }
                }
                
                // Fix A2: emit other statements with `self.` rewritten to `obj.`, then return obj
                if has_other {
                    result.push_str(";");
                    for stmt in &other_statements {
                        // Rewrite self.xxx / this.xxx → obj.xxx so the statements operate on the bound instance
                        let rewritten = stmt.replace("self.", "obj.").replace("this.", "obj.");
                        result.push_str(&format!("\n        {}", rewritten));
                    }
                    result.push_str("\n        obj");
                }
                
                result.push_str("\n    }");
            } else {
                // Regular method
                let sig = if method.ret_type == "void" {
                    format!(
                        "\n    {}fn {}({}{}) {{",
                        vis, rust_name, self_param, rust_params
                    )
                } else {
                    format!(
                        "\n    {}fn {}({}{}) -> {} {{",
                        vis, rust_name, self_param, rust_params, method.ret_type
                    )
                };

                result.push_str(&sig);

                if let Some(ref body) = method.body {
                    let mut body_content = body.trim_start_matches('{').trim_end_matches('}').to_string();
                    // B28: a readonly method borrows &self, so returning a
                    // non-Copy field moves out of it — clone instead.
                    if method.is_readonly {
                        body_content = self.clone_returned_fields(&body_content, &own_fields);
                    }
                    let transformed_body = self.transform_self_references_with_fields(
                        &body_content, 
                        Some(&field_path_map)
                    );
                    result.push_str(&transformed_body);
                } else {
                    result.push_str("()");
                }

                result.push_str("\n    }");
            }
        }

        if !has_ctor {
            result.push_str("\n    pub fn new() -> Self {\n        Self::default()\n    }");
        }

        result.push_str("\n}\n");
        result
    }

    /// Transform method parameters (add comma before self params)
    fn transform_method_params(&self, params: &str) -> String {
        if params.trim().is_empty() {
            String::new()
        } else {
            format!(", {}", self.transform_params(params))
        }
    }

    /// Transform method body content
    /// - this.x -> self.x
    /// - super(...) -> self.Parent::new(...)
    /// - method calls: obj.methodName() -> obj.method_name()
    /// - inherited field access: obj.field -> obj.ParentChain.field
    fn transform_self_references(&self, body: &str) -> String {
        self.transform_self_references_with_fields(body, None)
    }
    
    /// Transform method body with optional field path mapping for inheritance
    fn transform_self_references_with_fields(
        &self, 
        body: &str,
        field_path_map: Option<&std::collections::HashMap<String, String>>,
    ) -> String {
        let mut result = body.to_string();

        // Transform this.x -> self.x (Hust uses 'this', Rust uses 'self')
        // Pattern: this.field or this.method() -> self.field or self.method()
        use regex::Regex;
        
        // V0.2.7: Check for deprecated 'self' usage in Hust source
        let segs = Self::str_scan(&result);
        let self_re = Regex::new(r"\bself\b").unwrap();
        // A sentence inside a string literal is data, not a keyword. Only
        // flag `self` that appears in code.
        let self_hit = self_re
            .find_iter(&result)
            .find(|m| !Self::offset_in_string(&segs, m.start()));
        if let Some(m) = self_hit {
            eprintln!("[Hust Error] Deprecated keyword 'self' detected.");
            eprintln!("[Hust Error] Please use 'this' instead of 'self' in Hust code.");
            eprintln!("[Hust Error] Example: change 'self.x' to 'this.x'");
            let line_no = result[..m.start()].matches('\n').count() + 1;
            let line_txt = result.lines().nth(line_no - 1).unwrap_or("unknown location");
            eprintln!("[Hust Error] Found in line {}: {}", line_no, line_txt);
            panic!("Hust compilation failed: deprecated 'self' keyword used");
        }
        
        let this_re = Regex::new(r"\bthis\b").unwrap();
        // Skip `this` inside string literals for the same reason.
        let mut this_out = String::with_capacity(result.len());
        let mut this_last = 0usize;
        for m in this_re.find_iter(&result) {
            if Self::offset_in_string(&segs, m.start()) {
                continue;
            }
            this_out.push_str(&result[this_last..m.start()]);
            this_out.push_str("self");
            this_last = m.end();
        }
        this_out.push_str(&result[this_last..]);
        result = this_out;
        
        // Transform inherited field access: obj.field -> obj.ParentChain.field
        // Only for fields that are inherited (not defined in current class)
        if let Some(ref map) = field_path_map {
            for (field, path) in map.iter() {
                // Pattern: obj.field (not preceded by . or followed by ()
                // Use word boundary to avoid matching method calls
                let pattern = format!(r"(?<!\.)\b(\w+)\.{}{}", regex::escape(field), r"(?![\w(])");
                if let Ok(re) = Regex::new(&pattern) {
                    result = re.replace_all(&result, |caps: &regex::Captures| {
                        let obj = &caps[1];
                        format!("{}.{}", obj, path)
                    }).to_string();
                }
            }
        }

        // Transform super(...) -> self.Parent::new(...)
        // Note: This is a simplified version. In a real implementation,
        // we would need to know the parent class name.
        // For now, we'll just remove the super() call and let the user handle it
        let super_re = Regex::new(r"\bsuper\s*\([^)]*\)\s*;").unwrap();
        result = super_re.replace_all(&result, "// super() call removed").to_string();

        // Transform method calls from camelCase to snake_case
        // Pattern: .methodName( -> .method_name(
        let re = Regex::new(r"\.([a-z][a-zA-Z0-9]*)\s*\(").unwrap();
        result = re
            .replace_all(&result, |caps: &regex::Captures| {
                // r73: identifiers pass through unchanged (see note above)
                format!(".{}(", &caps[1])
            })
            .to_string();

        result
    }

    /// Build field path map for inheritance: field_name -> "Parent.GrandParent"
    /// For class C extends B extends A:
    /// - If A has field x, B has field y, C has field z:
    ///   - x -> "B.A" (accessed via self.B.A.x)
    ///   - y -> "B" (accessed via self.B.y)
    ///   - z -> None (defined in C, no path needed)
    fn build_field_path_map(
        &self,
        class_name: &str,
        class_table: &std::collections::HashMap<String, ClassInfo>,
        source: &str,
    ) -> std::collections::HashMap<String, String> {
        let mut map = std::collections::HashMap::new();
        
        // Get own fields (defined in this class)
        let own_fields: HashSet<String> = self.extract_class_fields(source, class_name);
        
        // Walk up parent chain
        let mut visited: HashSet<String> = HashSet::new();
        let mut current_parent = class_table.get(class_name).and_then(|info| info.parent.clone());
        let mut path_prefix = String::new();
        
        while let Some(ref parent) = current_parent {
            if !visited.insert(parent.clone()) {
                break; // Cycle detected
            }
            
            // Build path prefix: e.g., "Rect.Shape" for ColorRect -> Rect -> Shape
            if path_prefix.is_empty() {
                path_prefix = parent.clone();
            } else {
                path_prefix = format!("{}.{}", path_prefix, parent);
            }
            
            // Get parent's fields
            let parent_fields = self.extract_class_fields(source, parent);
            for field in parent_fields {
                // Only add if not defined in current class and not already in map
                if !own_fields.contains(&field) && !map.contains_key(&field) {
                    map.insert(field, path_prefix.clone());
                }
            }
            
            // Continue up the chain
            current_parent = class_table.get(parent).and_then(|info| info.parent.clone());
        }
        
        map
    }
    
    /// Extract field names from a class definition in source
    fn extract_class_fields(&self, source: &str, class_name: &str) -> HashSet<String> {
        use regex::Regex;
        let mut fields = HashSet::new();
        
        // Find class definition
        let class_re = Regex::new(&format!(
            r"(?m)^\s*class\s+{}\s*(?:extends\s+\w+)?\s*(?:implements\s+[\w,\s]+)?\s*\{{([\s\S]*?)^\}}",
            regex::escape(class_name)
        ));
        
        if let Ok(re) = class_re {
            if let Some(caps) = re.captures(source) {
                let body = &caps[1];
                // Match field declarations: Type name; or Type name = value;
                // Also match array types: Type[dim] name;
                // Exclude method definitions (which have parentheses)
                let field_re = Regex::new(r"(?m)^\s*(?:public\s+|private\s+)?(\w+(?:\[[^\]]+\])*)\s+([a-zA-Z_]\w*)\s*(?:=[^;]*)?;\s*$").unwrap();
                for fcaps in field_re.captures_iter(body) {
                    let field_name = fcaps[2].to_string();
                    // Skip if it looks like a method call (has parentheses after)
                    let after = &body[fcaps.get(0).unwrap().end()..];
                    if !after.trim_start().starts_with('(') {
                        fields.insert(field_name);
                    }
                }
            }
        }
        
        fields
    }
    
    // ─────────────────────────────────────────────────────────────────
    // RETIRED (2026-10-19, owner decision): identifier rewriting removed.
    //
    // Why: Hust is its own language, not a Rust front-end. The author's
    // naming style is preserved verbatim — `getArea` stays `getArea`,
    // `get_area` stays `get_area`. They are two different identifiers and
    // Rust lets them coexist; choosing both is the programmer's semantic
    // problem, not the transpiler's.
    //
    // Rust will emit `non_snake_case` warnings for camelCase names. That is
    // intentional: it nudges the author toward good naming without the
    // transpiler silently rewriting anything. Suppressing it with
    // `#![allow(non_snake_case)]` was rejected — hiding would break the
    // "transparent, no hidden magic" principle. Authors who need a clean
    // build can adopt another language core once those land.
    //
    // A previous proposal used `___` (three underscores) as a translation
    // marker so camelCase and snake_case would never collide. It was
    // withdrawn: it only existed to make rewriting safe, and rewriting is
    // no longer done at all.
    //
    // Kept (unused) for reference if a future language core ever requires
    // case normalisation. Do not call it from new code without an owner
    // decision recorded in Hust-Docs.
    // ─────────────────────────────────────────────────────────────────
    #[allow(dead_code)]
    /// Convert camelCase to snake_case (retired, see note above)
    fn to_snake_case(&self, name: &str) -> String {
        let mut result = String::new();
        let chars: Vec<char> = name.chars().collect();

        for (i, c) in chars.iter().enumerate() {
            if c.is_uppercase() && i > 0 {
                result.push('_');
                result.push(c.to_ascii_lowercase());
            } else {
                result.push(c.to_ascii_lowercase());
            }
        }

        result
    }
}

/// Class info for pre-parsed inheritance table
#[derive(Debug)]
struct ClassInfo {
    parent: Option<String>,
    interfaces: Vec<String>,
}

/// Nested class table entry
#[derive(Debug, Default)]
struct NestedClassTable {
    /// outer_class_name -> list of inner_class_names
    outer_to_inner: std::collections::HashMap<String, Vec<String>>,
    /// inner_class_name -> outer_class_name (reverse lookup)
    inner_to_outer: std::collections::HashMap<String, String>,
    /// full nested class definitions: "Outer.Inner" -> class_body
    nested_defs: std::collections::HashMap<String, String>,
}

/// Class field representation
#[derive(Debug)]
struct ClassField {
    name: String,
    type_name: String,
    visibility: Visibility,
}

/// r44: parsed form of a shape interface.
/// assoc_names: ordered, de-duplicated assoc-type list ("Item", "Key", ...).
#[derive(Debug)]
struct InterfaceShape {
    assoc_names: Vec<String>,
    methods: Vec<ShapeMethod>,
}

#[derive(Debug)]
struct ShapeMethod {
    name: String,
    params: Vec<ShapeParam>,
    ret: ShapeRet,
}

#[derive(Debug)]
struct ShapeParam {
    pname: String,
    assoc: Option<String>, // Some = untyped blank (Self::X)
}

#[derive(Debug)]
enum ShapeRet {
    Void,
    Blank(String), // untyped return: Self::<assoc>
}

/// r44 helper: `item`/`getValue`/`get_average` -> `Item`/`GetValue`/`GetAverage`.
/// Assoc-type names in traits must be PascalCase (Rust convention).
fn to_pascal_case(name: &str) -> String {
    name.split('_')
        .flat_map(|s| {
            // split camelCase boundaries
            let mut words: Vec<String> = Vec::new();
            let mut cur = String::new();
            for (i, c) in s.chars().enumerate() {
                if c.is_uppercase() && i > 0 {
                    words.push(std::mem::take(&mut cur));
                }
                cur.push(c);
            }
            if !cur.is_empty() {
                words.push(cur);
            }
            words
        })
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut cs = w.chars();
            match cs.next() {
                Some(f) => f.to_uppercase().collect::<String>() + &cs.as_str().to_lowercase(),
                None => String::new(),
            }
        })
        .collect()
}

/// Return the byte offset one past the `}` matching the `{` at `open`.
/// String literals are skipped so braces inside them do not affect depth.
fn match_brace(source: &str, open: usize) -> usize {
    let bytes = source.as_bytes();
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    let mut i = open;
    while i < bytes.len() {
        let c = bytes[i];
        if in_string {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == b'"' {
                in_string = false;
            }
        } else {
            match c {
                b'"' => in_string = true,
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return i + 1;
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    source.len()
}

/// Mask class/interface bodies with spaces (newlines preserved so line
/// numbers stay aligned with the original source). Shared by the
/// init-before-use reminder and the namespace function registry (r44:
/// class methods must not be registered as free functions).
fn mask_class_bodies(source: &str) -> String {
    let head_re = match regex::Regex::new(r"\b(?:class|interface)\s+\w+[^{;]*\{") {
        Ok(re) => re,
        Err(_) => return source.to_string(),
    };
    let bytes = source.as_bytes();
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for m in head_re.find_iter(source) {
        let mut depth = 0i32;
        let mut i = m.end() - 1; // position of '{'
        let mut end = bytes.len();
        while i < bytes.len() {
            match bytes[i] {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = i + 1;
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        spans.push((m.start(), end));
    }
    if spans.is_empty() {
        return source.to_string();
    }
    let mut bytes = source.as_bytes().to_vec();
    for (s, e) in &spans {
        for b in &mut bytes[*s..*e] {
            if *b != b'\n' {
                *b = b' ';
            }
        }
    }
    String::from_utf8(bytes).unwrap_or_else(|_| source.to_string())
}

/// Class method representation
#[derive(Debug)]
struct ClassMethod {
    name: String,
    ret_type: String,
    params: String,
    body: Option<String>,
    visibility: Visibility,
    is_readonly: bool,  // V0.2.6: readonly method modifier
}

/// Visibility enum
#[derive(Debug)]
enum Visibility {
    Public,
    Private,
}

/// Enum definition representation
#[derive(Debug)]
struct EnumDefinition {
    name: String,
    variants: Vec<String>,
}

/// Match branch representation
#[derive(Debug)]
struct MatchBranch {
    pattern: String,
    body: String,
}

impl Translator {
    /// Transform enum definitions
    /// enum Color { Red, Green, Blue } -> enum Color { Red, Green, Blue }
    fn transform_enum_definitions(&self, source: &str) -> Result<String, TranspileError> {
        // For now, Hust enum syntax is identical to Rust enum syntax
        // Just validate the enum definition
        let enum_regex = regex::Regex::new(r"enum\s+([A-Za-z_]\w*)\s*\{([^}]+)\}")
            .map_err(|e| TranspileError::ParseError(e.to_string()))?;
        
        let mut result = source.to_string();
        
        for cap in enum_regex.captures_iter(source) {
            let enum_name = cap.get(1).unwrap().as_str();
            let variants_str = cap.get(2).unwrap().as_str();
            
            // Parse variants
            let variants: Vec<String> = variants_str
                .split(',')
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .collect();
            
            // Validate: variant names should be valid identifiers
            for variant in &variants {
                if !variant.chars().next().map_or(false, |c| c.is_alphabetic() || c == '_') {
                    return Err(TranspileError::TransformError(
                        format!("Invalid enum variant name '{}' in enum '{}'", variant, enum_name)
                    ));
                }
            }
            
            // Hust enum syntax is identical to Rust, no transformation needed
            // Just mark it as processed (for future extensions)
        }
        
        Ok(result)
    }
    
    /// Transform enum value access
    /// Color.Red -> Color::Red
    fn transform_enum_value_access(&self, source: &str) -> Result<String, TranspileError> {
        // Collect real enum names first — inheritance field paths also look
        // like `Parent.Field` (both Capitalized) and must NOT be rewritten
        // to `Parent::Field` (q8 regression: rect.Rect.Shape.x).
        let enum_names: HashSet<String> = regex::Regex::new(r"(?m)^\s*enum\s+([A-Z]\w*)")
            .map_err(|e| TranspileError::ParseError(e.to_string()))?
            .captures_iter(source)
            .map(|c| c[1].to_string())
            .collect();

        if enum_names.is_empty() {
            return Ok(source.to_string());
        }

        // Match EnumName.VariantName pattern
        let enum_access_regex = regex::Regex::new(r"\b([A-Z]\w*)\.([A-Z]\w*)\b")
            .map_err(|e| TranspileError::ParseError(e.to_string()))?;

        let result = enum_access_regex.replace_all(source, |caps: &regex::Captures| {
            if enum_names.contains(&caps[1]) {
                format!("{}::{}", &caps[1], &caps[2])
            } else {
                caps[0].to_string() // inheritance path — leave `Parent.Field`
            }
        });

        Ok(result.to_string())
    }
    
    /// Transform match expressions
    /// Protect match branch bodies from transformation
    /// Replace { ... } with markers to prevent internal : from being transformed
    fn protect_match_bodies(&self, source: &str) -> String {
        let mut result = source.to_string();
        
        // Find match blocks and protect their bodies
        let mut i = 0;
        while i < result.len() {
            // Look for match keyword
            if let Some(match_pos) = result[i..].find("match ") {
                let abs_match_pos = i + match_pos;
                
                // Find the opening brace of match block
                if let Some(brace_pos) = result[abs_match_pos..].find('{') {
                    let abs_brace_pos = abs_match_pos + brace_pos;
                    
                    // Find matching closing brace
                    let mut depth = 1;
                    let mut j = abs_brace_pos + 1;
                    while j < result.len() && depth > 0 {
                        match result.chars().nth(j) {
                            Some('{') => depth += 1,
                            Some('}') => depth -= 1,
                            _ => {}
                        }
                        j += 1;
                    }
                    
                    if depth == 0 {
                        // Extract the match block content
                        let match_block = result[abs_brace_pos..j].to_string();
                        
                        // Protect code blocks inside match branches
                        let protected_block = self.protect_code_blocks_in_match(&match_block);
                        
                        // Replace original with protected version
                        result = format!("{}{}{}", &result[..abs_brace_pos], protected_block, &result[j..]);
                        
                        // Move past this match block
                        i = abs_brace_pos + protected_block.len();
                    } else {
                        i = abs_brace_pos + 1;
                    }
                } else {
                    i = abs_match_pos + 6;
                }
            } else {
                break;
            }
        }
        
        result
    }
    
    /// Protect code blocks inside match branches
    /// Replace { ... } with ###MATCH_BLOCK_N### markers
    fn protect_code_blocks_in_match(&self, match_block: &str) -> String {
        let mut result = String::new();
        let mut chars = match_block.chars().peekable();
        let mut block_count = 0;
        
        while let Some(c) = chars.next() {
            if c == '{' {
                // Check if this is a branch body (not the match block itself)
                // Find matching closing brace
                let mut depth = 1;
                let mut body = String::new();
                
                while let Some(bc) = chars.next() {
                    match bc {
                        '{' => {
                            depth += 1;
                            body.push(bc);
                        }
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                            body.push(bc);
                        }
                        _ => body.push(bc),
                    }
                }
                
                // Replace with marker
                let marker = format!("###MATCH_BLOCK_{}###", block_count);
                block_count += 1;
                result.push_str(&marker);
                
                // Store the body for later restoration (we'll embed it)
                // For now, just use the marker
            } else {
                result.push(c);
            }
        }
        
        result
    }
    
    /// Restore protected match bodies
    fn restore_match_bodies(&self, source: &str, bodies: &[(String, String)]) -> String {
        let mut result = source.to_string();
        
        for (marker, body) in bodies {
            result = result.replace(marker, &format!("{{{} }}", body));
        }
        
        result
    }

    /// match c { Color.Red : ..., default : ... } -> match c { Color::Red => ..., _ => ... }
    fn transform_match_expressions(&self, source: &str) -> Result<String, TranspileError> {
        // Strategy: protect code blocks first, then transform, then restore
        
        // Step 0: Check for exhaustive match (warning only, not blocking)
        self.check_match_exhaustiveness(source)?;
        
        // Step 1: Find and protect match branch bodies
        let (protected_source, protected_bodies) = self.extract_and_protect_match_bodies(source);
        
        // Step 2: Transform match expressions on protected source
        let transformed = self.transform_match_simple(&protected_source)?;
        
        // Step 3: Restore protected bodies
        let result = self.restore_protected_bodies(&transformed, &protected_bodies);
        
        Ok(result)
    }
    
    /// Check match exhaustiveness and output [Hust Note] if not exhaustive
    /// This is a non-blocking check - compilation continues regardless
    fn check_match_exhaustiveness(&self, source: &str) -> Result<(), TranspileError> {
        // Parse all enum definitions
        let enum_table = self.extract_enum_table(source);
        
        // Parse all match expressions and check exhaustiveness
        let mut chars = source.chars().peekable();
        let mut in_match = false;
        let mut match_brace_depth = 0;
        let mut current_match_var = String::new();
        let mut covered_variants: HashSet<String> = HashSet::new();
        let mut has_default = false;
        
        while let Some(c) = chars.next() {
            if !in_match {
                // Look for "match "
                if c == 'm' {
                    let mut word = String::from("m");
                    while let Some(&nc) = chars.peek() {
                        if nc.is_alphabetic() {
                            word.push(nc);
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    if word == "match" {
                        in_match = true;
                        match_brace_depth = 0;
                        covered_variants.clear();
                        has_default = false;
                        
                        // Read the variable being matched
                        while let Some(&nc) = chars.peek() {
                            if nc.is_whitespace() {
                                chars.next();
                            } else {
                                break;
                            }
                        }
                        let mut var_name = String::new();
                        while let Some(&nc) = chars.peek() {
                            if nc.is_alphanumeric() || nc == '_' {
                                var_name.push(nc);
                                chars.next();
                            } else {
                                break;
                            }
                        }
                        current_match_var = var_name;
                        continue;
                    }
                }
            } else {
                // Inside match block
                match c {
                    '{' => {
                        match_brace_depth += 1;
                    }
                    '}' => {
                        match_brace_depth -= 1;
                        if match_brace_depth == 0 {
                            // End of match block, check exhaustiveness
                            self.report_non_exhaustive_match(
                                &current_match_var,
                                &covered_variants,
                                has_default,
                                &enum_table,
                            );
                            in_match = false;
                        }
                    }
                    _ => {
                        // Check for enum variant patterns
                        if c.is_uppercase() {
                            let mut type_name = String::from(c);
                            while let Some(&nc) = chars.peek() {
                                if nc.is_alphanumeric() || nc == '_' {
                                    type_name.push(nc);
                                    chars.next();
                                } else {
                                    break;
                                }
                            }
                            
                            // Check if followed by .VariantName
                            if let Some(&'.') = chars.peek() {
                                chars.next(); // consume '.'
                                let mut variant_name = String::new();
                                while let Some(&nc) = chars.peek() {
                                    if nc.is_alphanumeric() || nc == '_' {
                                        variant_name.push(nc);
                                        chars.next();
                                    } else {
                                        break;
                                    }
                                }
                                
                                // Record covered variant
                                covered_variants.insert(format!("{}.{}", type_name, variant_name));
                            }
                        }
                        
                        // Check for default branch
                        if c == 'd' {
                            let mut word = String::from("d");
                            while let Some(&nc) = chars.peek() {
                                if nc.is_alphabetic() {
                                    word.push(nc);
                                    chars.next();
                                } else {
                                    break;
                                }
                            }
                            if word == "default" {
                                has_default = true;
                            }
                        }
                    }
                }
            }
        }
        
        Ok(())
    }
    
    /// Extract enum definitions from source
    fn extract_enum_table(&self, source: &str) -> HashMap<String, HashSet<String>> {
        let mut enum_table: HashMap<String, HashSet<String>> = HashMap::new();
        let enum_regex = regex::Regex::new(r"enum\s+([A-Za-z_]\w*)\s*\{([^}]+)\}")
            .unwrap();
        
        for cap in enum_regex.captures_iter(source) {
            let enum_name = cap.get(1).unwrap().as_str().to_string();
            let variants_str = cap.get(2).unwrap().as_str();
            
            let variants: HashSet<String> = variants_str
                .split(',')
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .collect();
            
            enum_table.insert(enum_name, variants);
        }
        
        enum_table
    }
    
    /// Report non-exhaustive match as [Hust Note] (non-blocking)
    fn report_non_exhaustive_match(
        &self,
        match_var: &str,
        covered: &HashSet<String>,
        has_default: bool,
        enum_table: &HashMap<String, HashSet<String>>,
    ) {
        // Skip if has default branch (covers all cases)
        if has_default {
            return;
        }
        
        // Find the type of the matched variable
        // For now, we check if any enum type matches the covered variants
        for (enum_name, variants) in enum_table {
            // Check if this enum is being matched
            let enum_prefix = format!("{}.", enum_name);
            let is_matching_this_enum = covered.iter().any(|v| v.starts_with(&enum_prefix));
            
            if is_matching_this_enum {
                // Find uncovered variants
                let uncovered: Vec<&String> = variants
                    .iter()
                    .filter(|v| !covered.contains(&format!("{}.{}", enum_name, v)))
                    .collect();
                
                if !uncovered.is_empty() {
                    let uncovered_str: Vec<String> = uncovered
                        .iter()
                        .map(|s| s.to_string())
                        .collect();
                    eprintln!(
                        "[Hust Note] match on '{}' is not exhaustive - missing variants: {}",
                        enum_name,
                        uncovered_str.join(", ")
                    );
                }
            }
        }
    }
    
    /// Extract match branch bodies and replace with markers
    fn extract_and_protect_match_bodies(&self, source: &str) -> (String, Vec<(String, String)>) {
        let mut result = String::new();
        let mut bodies = Vec::new();
        let mut chars = source.chars().peekable();
        let mut in_match = false;
        let mut match_brace_depth = 0;  // Track match block depth
        let mut block_count = 0;
        
        while let Some(c) = chars.next() {
            if !in_match {
                // Look for "match "
                if c == 'm' {
                    let mut word = String::from("m");
                    while let Some(&nc) = chars.peek() {
                        if nc.is_alphabetic() {
                            word.push(nc);
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    if word == "match" {
                        in_match = true;
                        match_brace_depth = 0;
                        result.push_str(&word);
                        result.push(' ');
                        continue;
                    } else {
                        result.push_str(&word);
                        continue;
                    }
                }
                result.push(c);
            } else {
                // Inside match block
                match c {
                    '{' => {
                        match_brace_depth += 1;
                        if match_brace_depth == 2 {
                            // This is a branch body, protect it
                            let mut body = String::new();
                            let mut depth = 1;
                            
                            while let Some(bc) = chars.next() {
                                match bc {
                                    '{' => {
                                        depth += 1;
                                        body.push(bc);
                                    }
                                    '}' => {
                                        depth -= 1;
                                        if depth == 0 {
                                            break;
                                        }
                                        body.push(bc);
                                    }
                                    _ => body.push(bc),
                                }
                            }
                            
                            let marker = format!("###MATCH_BLOCK_{}###", block_count);
                            block_count += 1;
                            bodies.push((marker.clone(), body));
                            result.push_str(&marker);
                            // Don't increment match_brace_depth for the closing brace of this block
                            match_brace_depth -= 1;
                            continue;
                        }
                        result.push(c);
                    }
                    '}' => {
                        match_brace_depth -= 1;
                        if match_brace_depth == 0 {
                            in_match = false;
                        }
                        result.push(c);
                    }
                    _ => result.push(c),
                }
            }
        }
        
        (result, bodies)
    }
    
    /// Simple match transformation (no code blocks to worry about)
    fn transform_match_simple(&self, source: &str) -> Result<String, TranspileError> {
        let mut result = String::new();
        let mut in_match_block = false;
        let mut brace_depth = 0;
        
        for line in source.lines() {
            let trimmed = line.trim();
            
            // Check if this line starts a match block
            if trimmed.starts_with("match ") && trimmed.contains('{') {
                in_match_block = true;
                brace_depth = 1;
                result.push_str(line);
                result.push('\n');
                continue;
            }
            
            if in_match_block {
                // Count braces
                brace_depth += line.matches('{').count();
                brace_depth -= line.matches('}').count();
                
                // Transform this line if it contains a match branch
                let transformed_line = if trimmed.contains(':') && !trimmed.starts_with("//") {
                    // Split on first ':' to separate pattern from body
                    if let Some(colon_pos) = line.find(':') {
                        let pattern = &line[..colon_pos];
                        let body = &line[colon_pos + 1..];
                        
                        // Transform pattern
                        let pattern = pattern.trim();
                        let transformed_pattern = if pattern == "default" {
                            "_".to_string()
                        } else {
                            // Transform enum access in pattern (Color.Red -> Color::Red)
                            let enum_access_regex = regex::Regex::new(r"\b([A-Z]\w*)\.([A-Z]\w*)\b")
                                .map_err(|e| TranspileError::ParseError(e.to_string()))?;
                            enum_access_regex.replace_all(pattern, "${1}::${2}").to_string()
                        };
                        
                        format!("{} => {}", transformed_pattern, body)
                    } else {
                        line.to_string()
                    }
                } else {
                    line.to_string()
                };
                
                result.push_str(&transformed_line);
                result.push('\n');
                
                // Check if match block ends
                if brace_depth == 0 {
                    in_match_block = false;
                }
            } else {
                result.push_str(line);
                result.push('\n');
            }
        }
        
        Ok(result)
    }
    
    /// Restore protected bodies
    fn restore_protected_bodies(&self, source: &str, bodies: &[(String, String)]) -> String {
        let mut result = source.to_string();
        
        for (marker, body) in bodies {
            // Replace marker with actual body (including braces)
            result = result.replace(marker, &format!("{{ {} }}", body));
        }
        
        result
    }
}

/// Main entry function
pub fn transpile(source: &str) -> Result<String, TranspileError> {
    let translator = Translator::default();
    translator.transpile(source)
}
