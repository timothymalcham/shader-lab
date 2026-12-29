; What the lab adds to the grammar's own highlighting. It goes before that, as the first
; pattern to match a word is the one that counts.

; the comments that the lab reads
((line_comment) @preproc
  (#match? @preproc "^//[ ]*@[a-z]"))

[ (int_literal) (hex_int_literal) (float_literal) ] @number

(named_component_expression
  component: (_) @property)

; what prelude.wgsl gives every shader
(call_expression
  (identifier) @title
  (#match? @title "^(src|src_blur|src_px|tex|tex_inside|tex_px|prev|to_linear|to_srgb|luma)$"))

((identifier) @variable.special
  (#match? @variable.special "^(u|params)$"))

((identifier) @constant
  (#match? @constant "^[A-Z][A-Z0-9_]+$"))
