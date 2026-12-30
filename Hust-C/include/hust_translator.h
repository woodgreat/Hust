/*
 * hust_translator.h - Translator for Hust-C
 * 
 * Converts Hust AST to C code
 */

#ifndef HUST_TRANSLATOR_H
#define HUST_TRANSLATOR_H

#include "hust_ast.h"

#define HUST_MAX_ARRAYS 128
#define HUST_MAX_STRINGS 128
#define HUST_MAX_OBJECTS 128
#define HUST_MAX_CLASSES 128
#define HUST_MAX_INTERFACES 32
#define HUST_MAX_IFACE_VARS 128
#define HUST_MAX_ARRAY_RETURNS 32
#define HUST_MAX_MODULES 64
#define HUST_MAX_CLASS_FIELDS 64

typedef struct {
    char name[64];
    char elem_type[32];
    int dims;
    bool is_dynamic;
} ArrayInfo;

typedef struct {
    char name[64];
} StringInfo;

typedef struct {
    char name[64];
    char class_name[64];
} ObjectInfo;

typedef struct {
    char name[64];
    char base_type[32];
    char dims[64];
    int dim_count;
    bool is_dynamic;
} ClassFieldInfo;

typedef struct {
    char name[64];
    char parent[64];
    char interface_name[64];
    bool is_enum;
    int field_count;
    ClassFieldInfo fields[HUST_MAX_CLASS_FIELDS];
} ClassInfo;

typedef struct {
    char name[64];
    int arity;
    bool has_return;
} InterfaceMethod;

typedef struct {
    char name[64];
    int method_count;
    InterfaceMethod methods[32];
} InterfaceInfo;

typedef struct {
    char name[64];
    char interface_name[64];
} IfaceVar;

typedef struct {
    char name[64];
    char dims[64];
} ArrayReturnFunc;

typedef struct {
    char name[64];
} ModuleInfo;

/* Translator structure */
typedef struct {
    ASTNode* ast;
    FILE* output;
    int indent_level;
    int error_count;
    ArrayInfo arrays[HUST_MAX_ARRAYS];
    int array_count;
    StringInfo strings[HUST_MAX_STRINGS];
    int string_count;
    ObjectInfo objects[HUST_MAX_OBJECTS];
    int object_count;
    ClassInfo classes[HUST_MAX_CLASSES];
    int class_count;
    InterfaceInfo interfaces[HUST_MAX_INTERFACES];
    int interface_count;
    IfaceVar iface_vars[HUST_MAX_IFACE_VARS];
    int iface_var_count;
    ArrayReturnFunc array_returns[HUST_MAX_ARRAY_RETURNS];
    int array_return_count;
    bool in_array_return;
    char array_return_out[64];
    ModuleInfo modules[HUST_MAX_MODULES];
    int module_count;
    bool in_match_block;
    char current_return_deep_class[64];
} Translator;

/* Function declarations */
Translator* translator_new(ASTNode* ast, FILE* output);
void translator_free(Translator* translator);
int translator_translate(Translator* translator);
void translator_write_indent(Translator* translator);
void translator_translate_node(Translator* translator, ASTNode* node);
void translator_translate_program(Translator* translator, ASTNode* node);
void translator_translate_function(Translator* translator, ASTNode* node);
void translator_translate_variable(Translator* translator, ASTNode* node);
void translator_translate_statement(Translator* translator, ASTNode* node);
void translator_translate_control_flow(Translator* translator, ASTNode* node);
void translator_translate_class(Translator* translator, ASTNode* node);
void translator_translate_interface(Translator* translator, ASTNode* node);
void translator_translate_class(Translator* translator, ASTNode* node);
void translator_translate_interface(Translator* translator, ASTNode* node);
void translator_translate_class(Translator* translator, ASTNode* node);
void translator_translate_interface(Translator* translator, ASTNode* node);

#endif /* HUST_TRANSLATOR_H */
