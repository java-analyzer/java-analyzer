(SOURCE_FILE
  (CLASS_DECL
    (CLASS_KW "class")
    (NAME (IDENT "ReceiverDemo"))
    (CLASS_BODY
      (L_CURLY "{")
      (METHOD_DECL
        (PRIMITIVE_TYPE (VOID_KW "void"))
        (NAME (IDENT "plain"))
        (PARAM_LIST
          (L_PAREN "(")
          (RECEIVER_PARAM
            (PATH_TYPE (NAME_REF (IDENT "ReceiverDemo")))
            (THIS_KW "this"))
          (R_PAREN ")"))
        (BLOCK
          (L_CURLY "{")
          (R_CURLY "}")))
      (METHOD_DECL
        (ARRAY_TYPE
          (PATH_TYPE (NAME_REF (IDENT "String")))
          (ANNOTATION
            (AT "@")
            (PATH (NAME_REF (IDENT "A"))))
          (L_BRACK "[")
          (R_BRACK "]"))
        (NAME (IDENT "annotated"))
        (PARAM_LIST
          (L_PAREN "(")
          (RECEIVER_PARAM
            (MODIFIER_LIST
              (ANNOTATION
                (AT "@")
                (PATH (NAME_REF (IDENT "A")))))
            (PATH_TYPE (NAME_REF (IDENT "ReceiverDemo")))
            (THIS_KW "this"))
          (COMMA ",")
          (PARAM
            (PATH_TYPE (NAME_REF (IDENT "String")))
            (NAME (IDENT "param")))
          (COMMA ",")
          (PARAM
            (PATH_TYPE (NAME_REF (IDENT "String")))
            (DOT3 "...")
            (NAME (IDENT "vararg")))
          (R_PAREN ")"))
        (BLOCK
          (L_CURLY "{")
          (RETURN_STMT
            (RETURN_KW "return")
            (LITERAL (NULL_KW "null"))
            (SEMICOLON ";"))
          (R_CURLY "}")))
      (CLASS_DECL
        (CLASS_KW "class")
        (NAME (IDENT "Inner"))
        (CLASS_BODY
          (L_CURLY "{")
          (CONSTRUCTOR_DECL
            (NAME (IDENT "Inner"))
            (PARAM_LIST
              (L_PAREN "(")
              (RECEIVER_PARAM
                (MODIFIER_LIST
                  (ANNOTATION
                    (AT "@")
                    (PATH (NAME_REF (IDENT "A")))))
                (PATH_TYPE (NAME_REF (IDENT "ReceiverDemo")))
                (NAME_REF (IDENT "ReceiverDemo"))
                (DOT ".")
                (THIS_KW "this"))
              (COMMA ",")
              (PARAM
                (PRIMITIVE_TYPE (INT_KW "int"))
                (NAME (IDENT "x")))
              (R_PAREN ")"))
            (BLOCK
              (L_CURLY "{")
              (R_CURLY "}")))
          (R_CURLY "}")))
      (CLASS_DECL
        (MODIFIER_LIST (STATIC_KW "static"))
        (CLASS_KW "class")
        (NAME (IDENT "Box"))
        (TYPE_PARAMS
          (L_ANGLE "<")
          (TYPE_PARAM (NAME (IDENT "T")))
          (R_ANGLE ">"))
        (CLASS_BODY
          (L_CURLY "{")
          (METHOD_DECL
            (PRIMITIVE_TYPE (VOID_KW "void"))
            (NAME (IDENT "generic"))
            (PARAM_LIST
              (L_PAREN "(")
              (RECEIVER_PARAM
                (PATH_TYPE
                  (NAME_REF (IDENT "Box"))
                  (TYPE_ARGS
                    (L_ANGLE "<")
                    (PATH_TYPE (NAME_REF (IDENT "T")))
                    (R_ANGLE ">")))
                (THIS_KW "this"))
              (COMMA ",")
              (PARAM
                (PATH_TYPE (NAME_REF (IDENT "T")))
                (NAME (IDENT "item")))
              (R_PAREN ")"))
            (BLOCK
              (L_CURLY "{")
              (R_CURLY "}")))
          (R_CURLY "}")))
      (R_CURLY "}"))))
