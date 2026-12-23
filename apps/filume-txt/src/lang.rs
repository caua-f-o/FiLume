//! Linguagens: como reconhecer, comentar, recuar e colorir. Os analisadores
//! são os da Lexilla (`filume_core::lexer`); aqui cada estilo deles vira uma
//! classe de cor comum a todas as linguagens.

use filume_core::lexer::Lexer;
use ropey::Rope;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Class {
    Plain,
    /// Nome qualquer: na tela pode virar função ou tipo.
    Ident,
    Comment,
    Keyword,
    Type,
    Text,
    Number,
    Op,
    Pre,
    Func,
    Tag,
    Attr,
    Var,
    Head,
    Add,
    Del,
    Error,
    Strong,
    Em,
}
use Class::*;
pub const CLASSES: usize = Em as usize + 1;

type Styles = &'static [(Class, &'static [u8])];

pub struct Lang {
    pub id: &'static str,
    pub name: &'static str,
    lexer: &'static str,
    /// Extensões e, com ponto ou maiúscula, nomes inteiros de arquivo.
    files: &'static [&'static str],
    pub line: &'static str,
    pub block: Option<(&'static str, &'static str)>,
    words: &'static [(usize, &'static str)],
    props: &'static [(&'static str, &'static str)],
    styles: Styles,
    /// Aspas que fecham sozinhas.
    pub quotes: &'static str,
    /// Recuo em arquivo novo: 0 é tabulação.
    pub indent: usize,
    /// Dois-pontos no fim da linha pede um recuo a mais.
    pub colon: bool,
    /// Nome seguido de parêntese é função; com inicial maiúscula, tipo.
    pub guess: bool,
}

const C: Styles = &[
    (Comment, &[1, 2, 3, 15, 17, 18, 23, 24, 26]),
    (Number, &[4]),
    (Keyword, &[5]),
    (Text, &[6, 7, 8, 12, 13, 14, 20, 21, 22, 25, 27]),
    (Pre, &[9]),
    (Op, &[10]),
    (Ident, &[11]),
    (Type, &[16, 19]),
];
const HTML: Styles = &[
    (Tag, &[1, 2, 11, 12, 13, 14, 18, 40, 55, 90, 105]),
    (Attr, &[3, 4, 8]),
    (Number, &[5, 45, 60, 122]),
    (Text, &[6, 7, 19, 24, 25, 48, 49, 51, 52, 53, 63, 64, 66, 67, 68, 119, 120, 94, 95, 97, 98]),
    (Comment, &[9, 20, 29, 42, 43, 44, 57, 58, 59, 124, 125, 92, 107]),
    (Var, &[10, 28, 104, 123, 126]),
    (Pre, &[15, 16, 17, 21, 22, 23, 26, 27, 30, 31]),
    (Ident, &[46, 61, 121 - 3]),
    (Keyword, &[47, 62, 121, 96]),
    (Op, &[50, 65, 127]),
];
const SQL: Styles = &[(Comment, &[1, 2, 3, 9, 13, 15, 17, 18]), (Number, &[4]), (Keyword, &[5, 8]), (Text, &[6, 7]), (Op, &[10, 24]), (Ident, &[11, 23]), (Type, &[16, 19, 20, 21, 22])];
const VB: Styles = &[(Comment, &[1, 19, 20, 21, 22]), (Number, &[2, 8, 17, 18]), (Keyword, &[3]), (Text, &[4, 9]), (Pre, &[5]), (Op, &[6]), (Ident, &[7]), (Type, &[10, 11, 12, 13]), (Error, &[16])];

const JS_WORDS: &str = "abstract as async await break case catch class const continue debugger declare default delete do else enum export extends finally for from function get if implements import in infer instanceof interface is keyof let module namespace new of package private protected public readonly return satisfies set static super switch this throw try type typeof var void while with yield true false null undefined NaN Infinity";
const JS_TYPES: &str = "any bigint boolean never number object string symbol unknown";
const CPP_WORDS: &str = "alignas alignof and and_eq asm auto bitand bitor break case catch class compl concept const consteval constexpr constinit const_cast continue co_await co_return co_yield decltype default delete do dynamic_cast else enum explicit export extern final for friend goto if import inline module mutable namespace new noexcept not not_eq nullptr operator or or_eq override private protected public register reinterpret_cast requires return sizeof static static_assert static_cast struct switch template this thread_local throw true false try typedef typeid typename union using virtual volatile while xor xor_eq NULL restrict _Bool _Generic _Static_assert";
const CPP_TYPES: &str = "bool char char8_t char16_t char32_t double float int long short signed unsigned void wchar_t size_t ssize_t ptrdiff_t intptr_t uintptr_t int8_t int16_t int32_t int64_t uint8_t uint16_t uint32_t uint64_t FILE string vector map set unordered_map unordered_set unique_ptr shared_ptr optional variant string_view";
const PHP_WORDS: &str = "abstract and array as bool break callable case catch class clone const continue declare default die do echo else elseif empty enddeclare endfor endforeach endif endswitch endwhile enum eval exit extends false final finally float fn for foreach from function global goto if implements include include_once instanceof insteadof int interface isset iterable list match mixed namespace never new null object or parent print private protected public readonly require require_once return self static string switch this throw trait true try unset use var void while xor yield";
const HTML_WORDS: &str = "";

const fn lang(id: &'static str, name: &'static str, lexer: &'static str, files: &'static [&'static str], styles: Styles) -> Lang {
    Lang { id, name, lexer, files, line: "", block: None, words: &[], props: &[], styles, quotes: "\"'", indent: 4, colon: false, guess: false }
}
const SLASH: Lang = Lang { line: "//", block: Some(("/*", "*/")), guess: true, ..lang("", "", "cpp", &[], C) };

pub const LANGS: &[Lang] = &[
    Lang { id: "c", name: "C", files: &["c", "h"], words: &[(0, CPP_WORDS), (1, CPP_TYPES)], ..SLASH },
    Lang { id: "cpp", name: "C++", files: &["cpp", "cc", "cxx", "hpp", "hh", "hxx", "inl", "ino", "mm", "m"], words: &[(0, CPP_WORDS), (1, CPP_TYPES)], ..SLASH },
    Lang {
        id: "cs",
        name: "C#",
        files: &["cs", "csx"],
        words: &[
            (0, "abstract add alias as ascending async await base break case catch checked class const continue default delegate descending do dynamic else enum equals event explicit extern false finally fixed for foreach from get global goto group if implicit in init interface internal into is join let lock nameof namespace new not null on operator or orderby out override params partial private protected public readonly record ref remove required return sealed select set sizeof stackalloc static struct switch this throw true try typeof unchecked unsafe using value var virtual volatile when where while with yield"),
            (1, "bool byte char decimal double float int long nint nuint object sbyte short string uint ulong ushort void"),
        ],
        ..SLASH
    },
    Lang { id: "css", name: "CSS", files: &["css", "scss", "less"], block: Some(("/*", "*/")), indent: 2, ..lang("css", "CSS", "css", &[], &[(Tag, &[1]), (Type, &[2, 3, 4, 10, 18, 19, 20, 21]), (Op, &[5]), (Attr, &[6, 7, 15, 17, 16]), (Number, &[8]), (Comment, &[9]), (Keyword, &[11, 12, 22]), (Text, &[13, 14]), (Var, &[23])]) },
    Lang {
        id: "dart",
        name: "Dart",
        lexer: "dart",
        files: &["dart"],
        styles: &[(Comment, &[1, 2, 3, 4]), (Text, &[5, 6, 7, 8, 9, 10, 11, 12, 13, 27]), (Ident, &[14, 21]), (Var, &[15, 17, 18, 19]), (Op, &[16]), (Number, &[20]), (Pre, &[22]), (Keyword, &[23, 24, 25]), (Type, &[26])],
        words: &[(0, "abstract as assert async await base break case catch class const continue covariant default deferred do dynamic else enum export extends extension external factory false final finally for get hide if implements import in interface is late library mixin new null of on operator part required rethrow return sealed set show static super switch sync this throw true try typedef var void when while with yield"), (3, "bool double int num String List Map Set Object Future Stream Iterable Never Null")],
        indent: 2,
        ..SLASH
    },
    lang("diff", "Diff", "diff", &["diff", "patch"], &[(Comment, &[1]), (Keyword, &[2]), (Head, &[3]), (Type, &[4]), (Del, &[5, 9, 11]), (Add, &[6, 8, 10]), (Var, &[7])]),
    Lang {
        id: "go",
        name: "Go",
        files: &["go"],
        words: &[
            (0, "break case chan const continue default defer else fallthrough for func go goto if import interface map package range return select struct switch type var true false nil iota"),
            (1, "any bool byte comparable complex64 complex128 error float32 float64 int int8 int16 int32 int64 rune string uint uint8 uint16 uint32 uint64 uintptr append cap clear close copy delete len make max min new panic print println recover"),
        ],
        props: &[("lexer.cpp.backquoted.strings", "1")],
        quotes: "\"'`",
        indent: 0,
        ..SLASH
    },
    Lang { block: Some(("<!--", "-->")), words: &[(0, HTML_WORDS), (1, JS_WORDS), (4, PHP_WORDS)], indent: 2, ..lang("html", "HTML", "hypertext", &["html", "htm", "xhtml", "vue", "svelte"], HTML) },
    Lang {
        id: "java",
        name: "Java",
        files: &["java"],
        words: &[
            (0, "abstract assert break case catch class const continue default do else enum exports extends false final finally for goto if implements import instanceof interface module native new non-sealed null package permits private protected public record requires return sealed static strictfp super switch synchronized this throw throws transient true try var volatile while with yield"),
            (1, "boolean byte char double float int long short void String Object Integer Long Double Boolean List Map Set"),
        ],
        props: &[("lexer.cpp.triplequoted.strings", "1")],
        ..SLASH
    },
    Lang { id: "js", name: "JavaScript", files: &["js", "mjs", "cjs", "jsx"], words: &[(0, JS_WORDS)], props: &[("lexer.cpp.backquoted.strings", "2"), ("lexer.cpp.allow.dollars", "1")], quotes: "\"'`", indent: 2, ..SLASH },
    Lang {
        line: "//",
        block: Some(("/*", "*/")),
        words: &[(0, "true false null")],
        props: &[("lexer.json.allow.comments", "1"), ("lexer.json.escape.sequence", "1")],
        quotes: "\"",
        indent: 2,
        ..lang("json", "JSON", "json", &["json", "jsonl", "ndjson", "jsonc", "json5", "geojson", "webmanifest", "ipynb"], &[(Number, &[1]), (Text, &[2, 3, 5, 9, 10]), (Attr, &[4, 12]), (Comment, &[6, 7]), (Op, &[8]), (Keyword, &[11]), (Error, &[13])])
    },
    Lang {
        id: "kotlin",
        name: "Kotlin",
        files: &["kt", "kts"],
        words: &[
            (0, "abstract actual annotation as break by catch class companion const constructor continue crossinline data do dynamic else enum expect external false final finally for fun get if import in infix init inline inner interface internal is lateinit noinline null object open operator out override package private protected public reified return sealed set super suspend tailrec this throw true try typealias typeof val var vararg when where while"),
            (1, "Any Array Boolean Byte Char Double Float Int List Long Map Nothing Set Short String Unit"),
        ],
        props: &[("lexer.cpp.triplequoted.strings", "1")],
        ..SLASH
    },
    Lang { line: "%", quotes: "", indent: 2, ..lang("latex", "LaTeX", "latex", &["tex", "sty", "cls"], &[(Keyword, &[1, 9]), (Tag, &[2, 5]), (Number, &[3, 6]), (Comment, &[4, 7]), (Text, &[8]), (Op, &[10]), (Attr, &[11]), (Error, &[12])]) },
    Lang {
        line: "--",
        block: Some(("--[[", "]]")),
        words: &[(0, "and break do else elseif end false for function goto if in local nil not or repeat return then true until while"), (1, "assert collectgarbage dofile error getmetatable ipairs load loadfile next pairs pcall print rawequal rawget rawlen rawset require select setmetatable tonumber tostring type xpcall _G _VERSION string table math io os coroutine utf8 debug")],
        guess: true,
        ..lang("lua", "Lua", "lua", &["lua"], &[(Comment, &[1, 2, 3]), (Number, &[4]), (Keyword, &[5]), (Text, &[6, 7, 8, 12]), (Pre, &[9, 20]), (Op, &[10]), (Ident, &[11]), (Func, &[13, 14, 15, 16, 17, 18, 19])])
    },
    Lang { line: "#", indent: 0, ..lang("make", "Makefile", "makefile", &["mk", "mak", "Makefile", "makefile", "GNUmakefile"], &[(Comment, &[1]), (Pre, &[2]), (Var, &[3]), (Op, &[4]), (Func, &[5]), (Error, &[9])]) },
    Lang {
        line: "#",
        words: &[
            (0, "add_compile_definitions add_compile_options add_custom_command add_custom_target add_definitions add_dependencies add_executable add_library add_link_options add_subdirectory add_test break cmake_minimum_required cmake_parse_arguments cmake_policy configure_file continue else elseif enable_language enable_testing endforeach endfunction endif endmacro endwhile execute_process export file find_file find_library find_package find_path find_program foreach function get_filename_component get_property get_target_property if include include_directories include_guard install link_directories link_libraries list macro mark_as_advanced math message option project return set set_property set_target_properties source_group string target_compile_definitions target_compile_features target_compile_options target_include_directories target_link_directories target_link_libraries target_link_options target_sources unset while"),
            (1, "ALL AND CACHE COMMAND COMMENT COMPONENTS CONFIG DEFINED DEPENDS EQUAL EXISTS FALSE FORCE GREATER IN INTERFACE LANGUAGES LESS LISTS MATCHES NOT OFF ON OR OUTPUT PARENT_SCOPE PRIVATE PROPERTIES PUBLIC QUIET REQUIRED SHARED STATIC STREQUAL TARGET TARGETS TRUE VERSION WORKING_DIRECTORY"),
        ],
        quotes: "\"",
        indent: 2,
        ..lang("cmake", "CMake", "cmake", &["cmake", "CMakeLists.txt"], &[(Comment, &[1]), (Text, &[2, 3, 4]), (Func, &[5]), (Attr, &[6]), (Var, &[7, 13]), (Keyword, &[9, 10, 11, 12]), (Type, &[8]), (Number, &[14])])
    },
    Lang { block: Some(("<!--", "-->")), props: &[("lexer.markdown.header.eolfill", "1")], quotes: "", indent: 2, ..lang("markdown", "Markdown", "markdown", &["md", "markdown", "mdown", "mkd"], &[(Strong, &[2, 3]), (Em, &[4, 5]), (Head, &[6, 7, 8, 9, 10, 11]), (Op, &[12, 13, 14, 17]), (Comment, &[15, 16]), (Func, &[18]), (Text, &[19, 20, 21]), (Attr, &[22, 23, 24])]) },
    Lang {
        line: "//",
        block: Some(("{", "}")),
        words: &[(0, "absolute abstract and array as asm assembler begin case class const constructor default destructor dispid div do downto else end except export exports external file final finalization finally for forward function goto if implementation implements in inherited initialization inline interface is label library message mod nil not object of on operator or out overload override packed private procedure program property protected public published raise read record reintroduce repeat resourcestring sealed set shl shr static stored strict string then threadvar to try type unit until uses var virtual while with write xor true false integer boolean char real double byte word cardinal")],
        quotes: "'",
        indent: 2,
        ..lang("pascal", "Pascal / Delphi", "pascal", &["pas", "dpr", "dpk", "lpr", "pp"], &[(Ident, &[1]), (Comment, &[2, 3, 4]), (Pre, &[5, 6, 14]), (Number, &[7, 8]), (Keyword, &[9]), (Text, &[10, 11, 12, 15]), (Op, &[13])])
    },
    Lang {
        line: "#",
        words: &[(0, "BEGIN CHECK END INIT and bless chomp chop chr close cmp continue defined delete die do each else elsif eq eval exists exit for foreach ge given goto grep gt if join keys last lc le length local lt map my ne next no not open or ord our package pop print printf push qq qw redo ref require reverse return say scalar shift sort splice split sprintf state sub substr tie tr uc undef unless unshift until use values wantarray warn when while x xor __DATA__ __END__")],
        guess: true,
        ..lang("perl", "Perl", "perl", &["pl", "pm", "t"], &[(Error, &[1]), (Comment, &[2, 3, 31]), (Number, &[4]), (Keyword, &[5]), (Text, &[6, 7, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 41, 42, 44]), (Pre, &[9]), (Op, &[8, 10]), (Ident, &[11]), (Var, &[12, 13, 14, 15, 16, 40, 43, 54, 55, 57, 61, 62, 64, 65, 66])])
    },
    Lang { id: "php", name: "PHP", files: &["php", "phtml", "php5", "php7"], lexer: "hypertext", line: "//", block: Some(("/*", "*/")), words: &[(1, JS_WORDS), (4, PHP_WORDS)], styles: HTML, guess: true, ..SLASH },
    Lang {
        line: "#",
        block: Some(("<#", "#>")),
        words: &[
            (0, "begin break catch class continue data define do dynamicparam else elseif end enum exit filter finally for foreach from function hidden if in param process return static switch throw trap try until using var while"),
            (1, "add-content add-member add-type clear-host compare-object convertfrom-json convertto-json copy-item export-csv foreach-object format-list format-table get-childitem get-ciminstance get-command get-content get-credential get-date get-help get-item get-itemproperty get-location get-member get-process get-service get-wmiobject group-object import-csv import-module install-module invoke-command invoke-expression invoke-restmethod invoke-webrequest join-path measure-object move-item new-item new-itemproperty new-object out-file out-null out-string read-host remove-item rename-item resolve-path select-object select-string set-content set-executionpolicy set-item set-itemproperty set-location sort-object split-path start-process start-service start-sleep stop-process stop-service tee-object test-connection test-path where-object write-error write-host write-output write-progress write-verbose write-warning"),
        ],
        ..lang("powershell", "PowerShell", "powershell", &["ps1", "psm1", "psd1"], &[(Comment, &[1, 13, 16]), (Text, &[2, 3, 14, 15]), (Number, &[4]), (Var, &[5]), (Op, &[6]), (Ident, &[7]), (Keyword, &[8]), (Func, &[9, 10, 11, 12])])
    },
    Lang {
        line: "#",
        words: &[
            (0, "False None True and as assert async await break case class continue def del elif else except finally for from global if import in is lambda match nonlocal not or pass raise return try while with yield"),
            (1, "abs all any bool bytes bytearray callable chr classmethod dict dir enumerate eval exec filter float format frozenset getattr hasattr hash help hex id input int isinstance issubclass iter len list map max memoryview min next object oct open ord pow print property range repr reversed round self set setattr slice sorted staticmethod str sum super tuple type vars zip __init__ __name__"),
        ],
        colon: true,
        guess: true,
        ..lang("python", "Python", "python", &["py", "pyw", "pyi", "SConstruct"], &[(Comment, &[1, 12]), (Number, &[2]), (Text, &[3, 4, 6, 7, 13, 16, 17, 18, 19]), (Keyword, &[5]), (Type, &[8, 14]), (Func, &[9]), (Op, &[10]), (Ident, &[11, 20]), (Pre, &[15])])
    },
    Lang {
        line: "#",
        words: &[(0, "break else for function if in next repeat return while TRUE FALSE NULL NA NaN Inf"), (1, "abs apply as.character as.numeric c cat colnames data.frame dim factor grepl is.na lapply length library list lm matrix max mean median min names ncol nrow paste paste0 plot print quantile read.csv rep require rownames sapply sd seq setwd str strsplit sub subset sum summary table tapply unique which write.csv")],
        indent: 2,
        guess: true,
        ..lang("r", "R", "r", &["r", "R"], &[(Comment, &[1]), (Keyword, &[2]), (Func, &[3, 4]), (Number, &[5]), (Text, &[6, 7, 13, 14, 15]), (Op, &[8, 10, 11]), (Ident, &[9, 12])])
    },
    Lang { line: ";", quotes: "\"", ..lang("reg", "Registro do Windows", "registry", &["reg"], &[(Comment, &[1]), (Attr, &[2]), (Text, &[3, 8]), (Number, &[4, 9, 10]), (Type, &[5]), (Tag, &[6]), (Del, &[7]), (Var, &[11]), (Op, &[12])]) },
    Lang {
        line: "#",
        block: Some(("=begin", "=end")),
        words: &[(0, "BEGIN END __FILE__ __LINE__ alias and begin break case class def defined? do else elsif end ensure false for if in include module next nil not or private protected public raise redo require require_relative rescue retry return self super then true undef unless until when while yield attr_accessor attr_reader attr_writer")],
        indent: 2,
        guess: true,
        ..lang("ruby", "Ruby", "ruby", &["rb", "rake", "gemspec", "Rakefile", "Gemfile"], &[(Error, &[1]), (Comment, &[2, 3, 19]), (Number, &[4]), (Keyword, &[5, 29]), (Text, &[6, 7, 12, 18, 20, 21, 22, 23, 24, 25, 26, 27, 28, 41, 42, 43, 44]), (Type, &[8, 15]), (Func, &[9]), (Op, &[10, 45]), (Ident, &[11, 30, 31, 40]), (Var, &[13, 14, 16, 17])])
    },
    Lang {
        id: "rust",
        name: "Rust",
        lexer: "rust",
        files: &["rs"],
        styles: &[(Comment, &[1, 2, 3, 4]), (Number, &[5]), (Keyword, &[6]), (Type, &[7, 8, 9, 10, 11, 12]), (Text, &[13, 14, 15, 21, 22, 23, 24, 25]), (Op, &[16]), (Ident, &[17]), (Var, &[18]), (Func, &[19]), (Error, &[20])],
        words: &[
            (0, "as async await break const continue crate dyn else enum extern false fn for if impl in let loop macro match mod move mut pub ref return self static struct super trait true type union unsafe use where while yield"),
            (1, "bool char f32 f64 i8 i16 i32 i64 i128 isize str u8 u16 u32 u64 u128 usize Self Box Option Result Some None Ok Err String Vec"),
        ],
        // o apóstrofo também marca tempo de vida
        quotes: "\"",
        ..SLASH
    },
    Lang {
        line: "#",
        words: &[(0, "alias bg break builtin case cd command continue declare do done echo elif else esac eval exec exit export false fg fi for function getopts hash help if in jobs kill let local popd printf pushd pwd read readonly return select set shift shopt source test then time times trap true type typeset ulimit umask unalias unset until wait while")],
        indent: 2,
        ..lang("shell", "Shell", "bash", &["sh", "bash", "zsh", "ksh", ".bashrc", ".bash_profile", ".zshrc", ".profile", "Dockerfile", "PKGBUILD"], &[(Error, &[1]), (Comment, &[2]), (Number, &[3]), (Keyword, &[4]), (Text, &[5, 6, 11, 12, 13]), (Op, &[7]), (Ident, &[8]), (Var, &[9, 10])])
    },
    Lang {
        line: "--",
        block: Some(("/*", "*/")),
        words: &[
            (0, "add all alter analyze and any as asc auto_increment begin between by cascade case cast check collate column commit constraint create cross current_date current_timestamp cursor database declare default delete desc distinct drop each else elsif end escape except execute exists explain fetch for foreign from full function grant group having if ignore ilike in index inner insert intersect into is join key language left like limit loop merge natural not null offset on or order outer over partition pragma primary procedure references release rename replace restrict return returning returns revoke right rollback row rows savepoint schema select sequence set table temp temporary then to transaction trigger truncate union unique update using values vacuum view when where while window with without"),
            (1, "bigint binary bit blob boolean bytea char character clob date datetime decimal double enum float int integer interval json jsonb longtext mediumtext money nchar number numeric nvarchar precision real serial smallint text time timestamp timestamptz tinyint uuid varbinary varchar varchar2 xml"),
        ],
        guess: false,
        props: &[("lexer.sql.numbersign.comment", "0")],
        ..lang("sql", "SQL", "sql", &["sql", "ddl", "dml", "pks", "pkb"], SQL)
    },
    Lang {
        id: "swift",
        name: "Swift",
        files: &["swift"],
        words: &[
            (0, "actor any as associatedtype async await break case catch class continue convenience default defer deinit didSet do else enum extension fallthrough false fileprivate final for func get guard if import in indirect infix init inout internal is isolated lazy let mutating nil nonisolated open operator optional override postfix precedencegroup prefix private protocol public repeat required rethrows return self set some static struct subscript super switch throw throws true try typealias unowned var weak where while willSet"),
            (1, "Any Array Bool Character Dictionary Double Float Int Int8 Int16 Int32 Int64 Never Optional Self Set String UInt UInt8 UInt16 UInt32 UInt64 Void"),
        ],
        props: &[("lexer.cpp.triplequoted.strings", "1")],
        ..SLASH
    },
    Lang { line: "#", indent: 2, words: &[(0, "true false inf nan")], ..lang("toml", "TOML", "toml", &["toml", "Cargo.lock"], &[(Comment, &[1]), (Ident, &[2]), (Keyword, &[3]), (Number, &[4, 14]), (Tag, &[5]), (Attr, &[6]), (Error, &[7]), (Op, &[8]), (Text, &[9, 10, 11, 12, 13, 15])]) },
    Lang { id: "ts", name: "TypeScript", files: &["ts", "tsx", "mts", "cts"], words: &[(0, JS_WORDS), (1, JS_TYPES)], props: &[("lexer.cpp.backquoted.strings", "2"), ("lexer.cpp.allow.dollars", "1")], quotes: "\"'`", indent: 2, ..SLASH },
    Lang {
        line: "'",
        words: &[(0, "addhandler addressof alias and andalso as boolean byref byte byval call case catch cbool cbyte cchar cdate cdbl cdec char cint class clng cobj const continue csng cstr ctype date decimal declare default delegate dim directcast do double each else elseif end endif enum erase error event exit explicit false finally for friend function get gettype global gosub goto handles if implements imports in inherits integer interface is isnot let lib like long loop me mod module mustinherit mustoverride mybase namespace new next not nothing notinheritable notoverridable object of on operator option optional or orelse overloads overridable overrides paramarray partial preserve private property protected public raiseevent readonly redim rem removehandler resume return select set shadows shared short single static step stop string structure sub synclock then throw to true try trycast typeof uinteger ulong until using variant wend when while with withevents writeonly xor")],
        quotes: "\"",
        ..lang("vb", "Visual Basic", "vb", &["vb", "bas", "frm", "vba", "vbs"], VB)
    },
    Lang { block: Some(("<!--", "-->")), indent: 2, props: &[("lexer.xml.allow.scripts", "0"), ("lexer.xml.allow.php", "0"), ("lexer.xml.allow.asp", "0")], ..lang("xml", "XML", "xml", &["xml", "svg", "xsd", "xsl", "xslt", "xaml", "wsdl", "rss", "atom", "kml", "gpx", "plist", "csproj", "vbproj", "vcxproj", "props", "targets", "config", "resx", "nfe"], HTML) },
    Lang { line: "#", indent: 2, colon: true, words: &[(0, "true false yes no on off null")], ..lang("yaml", "YAML", "yaml", &["yaml", "yml", ".clang-format"], &[(Comment, &[1]), (Attr, &[2]), (Keyword, &[3]), (Number, &[4]), (Var, &[5]), (Pre, &[6]), (Text, &[7]), (Error, &[8]), (Op, &[9])]) },
    Lang {
        id: "zig",
        name: "Zig",
        lexer: "zig",
        files: &["zig", "zon"],
        block: None,
        styles: &[(Comment, &[1, 2, 3]), (Number, &[4]), (Op, &[5]), (Text, &[6, 7, 8, 9, 18]), (Ident, &[10, 17]), (Func, &[11, 12]), (Keyword, &[13, 14, 15]), (Type, &[16])],
        words: &[(0, "addrspace align allowzero and anyframe anytype asm async await break callconv catch comptime const continue defer else enum errdefer error export extern false fn for if inline linksection noalias noinline nosuspend null opaque or orelse packed pub resume return struct suspend switch test threadlocal true try undefined union unreachable usingnamespace var volatile while"), (3, "anyerror anyopaque bool f16 f32 f64 f128 i8 i16 i32 i64 i128 isize noreturn type u8 u16 u32 u64 u128 usize void comptime_int comptime_float")],
        ..SLASH
    },
    Lang {
        line: "REM",
        words: &[(0, "assoc break call cd chcp chdir choice cls cmd color copy date defined del dir do echo else endlocal equ erase errorlevel exist exit find findstr for ftype geq goto gtr if in leq lss md mkdir mklink more move neq not nul path pause popd prompt pushd rd reg ren rename rmdir robocopy set setlocal shift shutdown sort start taskkill tasklist time timeout title tree type ver verify vol where xcopy")],
        quotes: "\"",
        ..lang("batch", "Lote (BAT)", "batch", &["bat", "cmd"], &[(Comment, &[1, 8]), (Keyword, &[2]), (Func, &[3]), (Op, &[4, 7]), (Type, &[5]), (Var, &[6])])
    },
    Lang { line: ";", quotes: "", ..lang("ini", "INI / configuração", "props", &["ini", "cfg", "conf", "inf", "desktop", "service", "url", ".editorconfig", ".gitconfig"], &[(Comment, &[1]), (Tag, &[2]), (Op, &[3]), (Text, &[4]), (Attr, &[5])]) },
    Lang { line: "#", quotes: "", ..lang("properties", "Properties / env", "props", &["properties", "env", ".env", ".gitignore", ".gitattributes", ".dockerignore", ".npmrc"], &[(Comment, &[1]), (Tag, &[2]), (Op, &[3]), (Text, &[4]), (Attr, &[5])]) },
];

pub fn by_id(id: &str) -> Option<&'static Lang> {
    LANGS.iter().find(|l| l.id == id)
}

/// Pelo nome escrito num bloco de código do Markdown: "rust", "c++", "sh"…
pub fn by_name(n: &str) -> Option<&'static Lang> {
    let n = n.trim().to_lowercase();
    let n = match n.as_str() {
        "" | "text" | "txt" => return None,
        "javascript" | "jsonc" | "node" => "js",
        "typescript" => "ts",
        "bash" | "zsh" | "console" | "terminal" => "shell",
        "c#" | "csharp" => "cs",
        "c++" => "cpp",
        "golang" => "go",
        "powershell" | "pwsh" => "ps1",
        "batch" | "cmd" | "dos" => "bat",
        "patch" => "diff",
        "markdown" => "md",
        o => o,
    };
    by_id(n).or_else(|| LANGS.iter().find(|l| l.name.to_lowercase() == n || l.files.contains(&n)))
}

/// Pelo nome do arquivo e, na falta, pela primeira linha.
pub fn detect(name: &str, text: &Rope) -> Option<&'static Lang> {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_lowercase());
    let whole = |f: &str| f.starts_with('.') || f.chars().any(|c| c.is_uppercase() || c == '.');
    let hit = LANGS.iter().find(|l| l.files.iter().any(|f| if whole(f) { *f == name } else { *f == name && !name.contains('.') && f.len() > 5 || ext.as_deref() == Some(f) }));
    if hit.is_some() {
        return hit;
    }
    // nome com outra extensão conhecida: é texto comum
    if ext.as_deref().is_some_and(|e| matches!(e, "txt" | "log" | "csv" | "tsv" | "nfo" | "srt" | "vtt" | "ass")) {
        return None;
    }
    let first: String = text.chars().take(200).take_while(|c| !matches!(c, '\n' | '\r')).collect();
    let id = if let Some(s) = first.strip_prefix("#!") {
        [("python", "python"), ("node", "js"), ("deno", "ts"), ("perl", "perl"), ("ruby", "ruby"), ("php", "php"), ("lua", "lua"), ("sh", "shell")].iter().find(|(k, _)| s.contains(k))?.1
    } else if first.starts_with("<?xml") {
        "xml"
    } else if first.get(..9).is_some_and(|s| s.eq_ignore_ascii_case("<!doctype")) && first.to_lowercase().contains("html") {
        "html"
    } else {
        return None;
    };
    by_id(id)
}

impl Lang {
    pub fn lexer(&self) -> Option<Lexer> {
        let mut x = Lexer::new(self.lexer)?;
        for (k, v) in [("fold", "1"), ("fold.compact", "0"), ("fold.comment", "1"), ("fold.html", "1"), ("fold.preprocessor", "1"), ("lexer.cpp.track.preprocessor", "0"), ("lexer.cpp.update.preprocessor", "0")].iter().chain(self.props) {
            x.set(k, v);
        }
        for (n, w) in self.words {
            x.words(*n, w);
        }
        Some(x)
    }
    /// Estilo do analisador → classe.
    pub fn table(&self) -> [Class; 256] {
        let mut t = [Plain; 256];
        for (c, v) in self.styles {
            for s in *v {
                t[*s as usize] = *c;
            }
        }
        t
    }
}

/// Recuo usado no arquivo: `None` se não dá para saber.
pub fn indent_of(text: &Rope) -> Option<usize> {
    let (mut tabs, mut n) = (0, [0usize; 9]);
    let mut prev = 0;
    for l in text.lines().take(3000) {
        let mut w = 0;
        let mut tab = false;
        let mut blank = true;
        for c in l.chars().take(200) {
            match c {
                ' ' => w += 1,
                '\t' => {
                    tab = true;
                    blank = false;
                    break;
                }
                '\n' | '\r' => break,
                // " * " de comentário longo não é recuo
                '*' => break,
                _ => {
                    blank = false;
                    break;
                }
            }
        }
        if blank {
            continue;
        }
        if tab {
            tabs += 1;
            continue;
        }
        let d = usize::abs_diff(w, prev);
        if (2..=8).contains(&d) {
            n[d] += 1;
        }
        prev = w;
    }
    let (best, count) = n.iter().enumerate().max_by_key(|(i, c)| (**c, 9 - *i))?;
    if tabs > *count {
        return Some(0);
    }
    (*count > 0).then_some(best)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_has_a_lexer_and_unique_id() {
        for (i, l) in LANGS.iter().enumerate() {
            assert!(!l.id.is_empty() && !l.name.is_empty() && !l.files.is_empty(), "{}", l.name);
            assert!(!LANGS[..i].iter().any(|o| o.id == l.id), "{}", l.id);
            let mut x = l.lexer().unwrap_or_else(|| panic!("{}", l.id));
            x.edit(0, 0, "a b\n");
            assert_eq!(x.run(4, 100), 4);
        }
    }

    #[test]
    fn detection() {
        let id = |n: &str, t: &str| detect(n, &Rope::from_str(t)).map(|l| l.id);
        assert_eq!(id("main.rs", ""), Some("rust"));
        assert_eq!(id("A.JSON", ""), Some("json"));
        assert_eq!(id("CMakeLists.txt", ""), Some("cmake"));
        assert_eq!(id("Makefile", ""), Some("make"));
        assert_eq!(id(".gitignore", ""), Some("properties"));
        assert_eq!(id("script", "#!/usr/bin/env python3\n"), Some("python"));
        assert_eq!(id("roda", "#!/bin/sh\n"), Some("shell"));
        assert_eq!(id("nota.txt", "<?xml version='1.0'?>"), None);
        assert_eq!(id("Sem título", "<?xml version='1.0'?>"), Some("xml"));
        assert_eq!(id("Sem título", "ação é útil"), None);
        assert_eq!(id("c", ""), None);
        assert_eq!(id("a.r", ""), Some("r"));
    }

    #[test]
    fn indentation_is_read_from_the_file() {
        let f = |s: &str| indent_of(&Rope::from_str(s));
        assert_eq!(f("a {\n  b {\n    c\n  }\n}\n"), Some(2));
        assert_eq!(f("a:\n    b:\n        c\n    d\n"), Some(4));
        assert_eq!(f("a {\n\tb\n\tc\n}\n"), Some(0));
        assert_eq!(f("a\nb\n"), None);
        assert_eq!(f("/*\n * x\n * y\n */\nfn {\n    a\n}\n"), Some(4));
    }
}
