; Highlights for tree-sitter-kotlin, which follows fwcd's node names.
; When patterns capture the same node, the first one wins.

(line_comment) @comment
(multiline_comment) @comment
(shebang_line) @comment

(string_literal) @string
(character_literal) @string
(character_escape_seq) @string.escape
(interpolation_identifier_start) @punctuation.special
(interpolated_identifier) @embedded
(interpolation_expression_start) @punctuation.special
(interpolated_expression) @embedded
(interpolation_expression_end) @punctuation.special

(integer_literal) @number
(long_literal) @number
(hex_literal) @number
(bin_literal) @number
(unsigned_literal) @number
(real_literal) @number
(boolean_literal) @constant.builtin
(null_literal) @constant.builtin

(annotation "@" @attribute)
(annotation (user_type (type_identifier) @attribute))
(annotation (constructor_invocation (user_type (type_identifier) @attribute)))
(file_annotation "@" @attribute)
(file_annotation (user_type (type_identifier) @attribute))
(label) @label

(function_declaration (simple_identifier) @function)
(call_expression . (simple_identifier) @function.call)
(call_expression (navigation_expression (navigation_suffix (simple_identifier) @function.call) .))

(type_identifier) @type
(enum_entry (simple_identifier) @constant)
(navigation_suffix (simple_identifier) @property)

(parameter (simple_identifier) @variable.parameter)
(parameter_with_optional_type (simple_identifier) @variable.parameter)

(this_expression) @variable.builtin
(super_expression) @variable.builtin

[
  (class_modifier) (member_modifier) (function_modifier) (property_modifier)
  (platform_modifier) (variance_modifier) (parameter_modifier) (visibility_modifier)
  (reification_modifier) (inheritance_modifier)
] @keyword

[
  "package" "import" "class" "interface" "object" "val" "var" "typealias" "fun"
  "constructor" "by" "companion" "init" "this" "super" "where" "out"
  "if" "else" "when" "try" "catch" "finally" "for" "do" "while" "throw" "return"
  "break" "continue" "as" "is" "in" "get" "set" "field"
  "abstract" "final" "open" "sealed" "data" "enum" "inner" "annotation" "value"
  "inline" "infix" "operator" "suspend" "tailrec" "external" "override" "lateinit"
  "const" "vararg" "noinline" "crossinline" "dynamic"
  "public" "private" "protected" "internal" "expect" "actual"
] @keyword
