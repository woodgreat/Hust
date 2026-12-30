/*
 * hust_translator.c - Translator implementation for Hust-C
 * 
 * Converts Hust AST to C code
 */

#include "../include/hust_translator.h"
#include "../include/hust_mappings.h"
#include <ctype.h>

static void translator_register_string_params(Translator* translator, const char* params);
static void translator_register_array_params(Translator* translator, const char* params);
static void translator_register_class_params(Translator* translator, const char* params);
static bool translator_try_translate_class_decl(Translator* translator, const char* line);
static bool translator_class_has_deep_fields(Translator* translator, const char* class_name);
static void translator_emit_class_param_clones(Translator* translator, const char* params);
static bool translator_is_known_class(Translator* translator, const char* name, size_t len);
static bool translator_rewrite_class_field_ops(Translator* translator, const char* class_name,
                                               const char* text, char* out, size_t out_size);
static bool translator_rewrite_class_string_comparisons(Translator* translator,
                                                         const char* class_name,
                                                         const char* text,
                                                         char* out, size_t out_size);
static bool translator_rewrite_class_string_assign(Translator* translator,
                                                   const char* class_name,
                                                   const char* text,
                                                   char* out, size_t out_size);

/* Create a new translator */
Translator* translator_new(ASTNode* ast, FILE* output) {
    Translator* translator = (Translator*)malloc(sizeof(Translator));
    if (!translator) return NULL;
    
    translator->ast = ast;
    translator->output = output ? output : stdout;
    translator->indent_level = 0;
    translator->error_count = 0;
    translator->array_count = 0;
    translator->string_count = 0;
    translator->object_count = 0;
    translator->class_count = 0;
    translator->interface_count = 0;
    translator->iface_var_count = 0;
    translator->array_return_count = 0;
    translator->in_array_return = false;
    translator->array_return_out[0] = '\0';
    translator->module_count = 0;
    translator->in_match_block = false;
    translator->current_return_deep_class[0] = '\0';
    
    return translator;
}

/* Free translator */
void translator_free(Translator* translator) {
    if (!translator) return;
    free(translator);
}

/* Write indentation */
void translator_write_indent(Translator* translator) {
    if (!translator) return;
    
    for (int i = 0; i < translator->indent_level; i++) {
        fprintf(translator->output, "    ");
    }
}

static bool translator_ast_contains(const ASTNode* node, const char* needle) {
    if (!node || !needle) return false;
    if (node->value && strstr(node->value, needle)) return true;
    for (int i = 0; i < node->child_count; i++) {
        if (translator_ast_contains(node->children[i], needle)) return true;
    }
    return false;
}

/* Translate AST to C code */
int translator_translate(Translator* translator) {
    if (!translator || !translator->ast) return -1;
    
    /* Layer-1 dialect check: mixed cores are not allowed. */
    bool has_c = false;
    bool has_rust = false;
    for (int i = 0; i < translator->ast->child_count; i++) {
        const char* v = translator->ast->children[i]->value;
        if (!v) continue;
        if (strstr(v, "use C.")) has_c = true;
        if (strstr(v, "use RUST.")) has_rust = true;
    }
    if (has_c && has_rust) {
        fprintf(stderr, "Error: mixed language cores are not allowed (C.* and RUST.*).\n");
        translator->error_count++;
    }
    
    /* Import before use: printf requires C.stdio.* in the C dialect. */
    if (translator_ast_contains(translator->ast, "printf(") &&
        !translator_ast_contains(translator->ast, "use C.stdio.*")) {
        fprintf(stderr, "Error: `printf` requires `use C.stdio.*;` in the C core.\n");
        translator->error_count++;
    }
    
    /* Write C header. C library headers are imported via C.* modules. */
    fprintf(translator->output, "#include <stdbool.h>\n");
    fprintf(translator->output, "#include <stdint.h>\n");
    fprintf(translator->output, "#include <stddef.h>\n");
    fprintf(translator->output, "#include <stdlib.h>\n");
    fprintf(translator->output, "#include <string.h>\n");
    fprintf(translator->output, "#include \"hust_error.h\"\n");
    fprintf(translator->output, "#include \"hust_vec.h\"\n");
    fprintf(translator->output, "#include \"hust_string.h\"\n");
    fprintf(translator->output, "#define null NULL\n");
    fprintf(translator->output, "#define HUST_MOVE_VALUE(x) (x)\n");
    fprintf(translator->output, "\n");
    
    /* Translate root node */
    translator_translate_node(translator, translator->ast);
    
    return translator->error_count > 0 ? 1 : 0;
}

/* Translate a single AST node */
/* Forward declarations for match translation helpers */
static void translator_translate_match_case(Translator* translator, const char* line);
static void translator_translate_match_case_body(Translator* translator, const char* line);

void translator_translate_node(Translator* translator, ASTNode* node) {
    if (!translator || !node) return;
    
    switch (node->type) {
        case NODE_PROGRAM:
            translator_translate_program(translator, node);
            break;
        case NODE_FUNCTION_DEF:
            translator_translate_function(translator, node);
            break;
        case NODE_VARIABLE_DECL:
            translator_translate_variable(translator, node);
            break;
        case NODE_CONTROL_FLOW:
            translator_translate_control_flow(translator, node);
            break;
        case NODE_CLASS_DEF:
            translator_translate_class(translator, node);
            break;
        case NODE_ENUM_DEF:
            translator_translate_enum(translator, node);
            break;
        case NODE_MATCH_CASE:
            translator_translate_match_case(translator, node->value);
            translator_translate_match_case_body(translator, node->value);
            break;
        case NODE_RETURN:
        case NODE_STATEMENT:
            translator_translate_statement(translator, node);
            break;
        case NODE_BLOCK:
            /* Handle closing brace */
            if (node->value && strcmp(node->value, "}") == 0) {
                translator->indent_level--;
                if (translator->indent_level < 0) translator->indent_level = 0;
                translator_write_indent(translator);
                fprintf(translator->output, "}\n");
            }
            break;
        default:
            /* Copy as-is for now */
            translator_write_indent(translator);
            fprintf(translator->output, "%s\n", node->value ? node->value : "");
            break;
    }
}

/* Translate program node (root) */
void translator_translate_program(Translator* translator, ASTNode* node) {
    if (!translator || !node) return;
    
    /* Translate all children */
    for (int i = 0; i < node->child_count; i++) {
        translator_translate_node(translator, node->children[i]);
    }
}

/* ============================================
 * Function Translation Helpers
 * ============================================ */

/* Helper: Check if function is main */
static bool translator_is_main_function(const char* line) {
    if (!line) return false;
    return (strncmp(line, "void main()", 11) == 0);
}

/* Helper: Remove 'public ' prefix from line */
static const char* translator_remove_public_prefix(const char* line) {
    if (!line) return NULL;
    if (strncmp(line, "public ", 7) == 0) {
        return line + 7;
    }
    return line;
}

/* Helper: Parse function signature into components */
typedef struct {
    char return_type[32];
    char func_name[64];
    char params[128];
} FunctionSignature;

static bool translator_parse_function_signature(const char* line, FunctionSignature* sig) {
    if (!line || !sig) return false;
    
    int i = 0, j = 0;
    
    /* Extract return type */
    while (line[i] && line[i] != ' ' && line[i] != '\t' && j < 31) {
        sig->return_type[j++] = line[i++];
    }
    sig->return_type[j] = '\0';
    
    /* Skip whitespace */
    while (line[i] == ' ' || line[i] == '\t') i++;
    
    /* Extract function name */
    j = 0;
    while (line[i] && line[i] != '(' && j < 63) {
        sig->func_name[j++] = line[i++];
    }
    sig->func_name[j] = '\0';
    
    /* Skip ( */
    if (line[i] == '(') i++;
    
    /* Extract parameters (nested parentheses are part of interface types) */
    j = 0;
    int depth = 1;
    while (line[i] && depth > 0 && j < 127) {
        if (line[i] == '(') {
            depth++;
            sig->params[j++] = line[i++];
        } else if (line[i] == ')') {
            depth--;
            if (depth > 0) sig->params[j++] = line[i];
            i++;
        } else {
            sig->params[j++] = line[i++];
        }
    }
    sig->params[j] = '\0';
    
    return true;
}

static InterfaceInfo* translator_find_interface(Translator* translator,
                                                const char* name, size_t len);
static void translator_register_iface_var(Translator* translator,
                                          const char* name, const char* iface);
static bool translator_rewrite_interface_calls(Translator* translator,
                                               const char* text,
                                               char* out, size_t out_size);
static const char* translator_c_type_ex(const char* hust_type,
                                        char* buf, size_t buf_size);
static void translator_rewrite_type_tokens(const char* line,
                                           char* out, size_t out_size);

/* Helper: Convert a single parameter from Hust to C */
static void translator_convert_param(Translator* translator, const char* param,
                                     char* c_param, size_t c_param_size) {
    if (!param || !c_param || c_param_size == 0) return;
    
    char p_type[32] = {0};
    char p_name[32] = {0};
    int k = 0, l = 0;
    
    /* Trim leading whitespace */
    while (*param == ' ' || *param == '\t') param++;
    
    /* Extract type */
    while (param[k] && param[k] != ' ' && param[k] != '\t' && l < 31) {
        p_type[l++] = param[k++];
    }
    p_type[l] = '\0';
    
    /* Skip whitespace */
    while (param[k] == ' ' || param[k] == '\t') k++;
    
    /* Extract name */
    l = 0;
    while (param[k] && param[k] != ' ' && param[k] != '\t' && param[k] != ',' && l < 31) {
        p_name[l++] = param[k++];
    }
    p_name[l] = '\0';
    
    /* Convert type */
    if (strchr(p_type, '(')) {
        char iface[64] = {0};
        size_t in = 0;
        const char* ip = p_type;
        while (*ip && *ip != '(' && in < sizeof(iface) - 1) {
            iface[in++] = *ip++;
        }
        iface[in] = '\0';
        if (translator && translator_find_interface(translator, iface, in)) {
            snprintf(c_param, c_param_size, "%s_Handle %s", iface, p_name);
            translator_register_iface_var(translator, p_name, iface);
            return;
        }
    }
    
    if (strchr(p_type, '[')) {
        char base[32] = {0};
        const char* bracket = strchr(p_type, '[');
        size_t blen = (size_t)(bracket - p_type);
        if (blen >= sizeof(base)) blen = sizeof(base) - 1;
        memcpy(base, p_type, blen);
        base[blen] = '\0';
        
        if (strstr(bracket, "[]")) {
            snprintf(c_param, c_param_size, "HustVec_%s %s", base, p_name);
        } else {
            snprintf(c_param, c_param_size, "%s %s%s", get_c_type(base), p_name, bracket);
        }
    } else {
        char type_buf[128] = {0};
        snprintf(c_param, c_param_size, "%s %s",
                 translator_c_type_ex(p_type, type_buf, sizeof(type_buf)), p_name);
    }
}

/* Helper: Convert all parameters from Hust to C */
static void translator_convert_params(Translator* translator, const char* params,
                                      char* c_params, size_t c_params_size) {
    if (!params || !c_params || c_params_size == 0) return;
    
    c_params[0] = '\0';
    
    if (strlen(params) == 0) {
        strncpy(c_params, "void", c_params_size - 1);
        c_params[c_params_size - 1] = '\0';
        return;
    }
    
    /* Parse each parameter: type name */
    char param_copy[128];
    strncpy(param_copy, params, sizeof(param_copy) - 1);
    param_copy[sizeof(param_copy) - 1] = '\0';
    
    char* token = strtok(param_copy, ",");
    bool first = true;
    
    while (token) {
        char c_param[64] = {0};
        translator_convert_param(translator, token, c_param, sizeof(c_param));
        
        if (!first) {
            strncat(c_params, ", ", c_params_size - strlen(c_params) - 1);
        }
        strncat(c_params, c_param, c_params_size - strlen(c_params) - 1);
        
        first = false;
        token = strtok(NULL, ",");
    }
}

/* Helper: Output function signature to file */
static void translator_output_function_signature(Translator* translator, const char* return_type, const char* func_name, const char* params) {
    if (!translator || !return_type || !func_name || !params) return;
    
    fprintf(translator->output, "%s %s(%s) {\n", return_type, func_name, params);
    translator->indent_level++;
}

/* Translate function definition - refactored */
void translator_translate_function(Translator* translator, ASTNode* node) {
    if (!translator || !node || !node->value) return;
    
    char line[256];
    strncpy(line, node->value, sizeof(line) - 1);
    line[sizeof(line) - 1] = '\0';
    
    translator->in_array_return = false;
    translator->current_return_deep_class[0] = '\0';
    
    /* Check for main function */
    if (translator_is_main_function(line)) {
        fprintf(translator->output, "int main(void) {\n");
        translator->indent_level++;
        return;
    }
    
    /* Remove 'public ' prefix */
    const char* func_start = translator_remove_public_prefix(line);
    
    /* Parse function signature */
    FunctionSignature sig = {0};
    if (!translator_parse_function_signature(func_start, &sig)) {
        fprintf(stderr, "Error: Failed to parse function signature\n");
        return;
    }
    
    /* Array return: lower to an out-parameter. */
    if (strchr(sig.return_type, '[')) {
        char base[32] = {0};
        const char* bracket = strchr(sig.return_type, '[');
        size_t blen = (size_t)(bracket - sig.return_type);
        if (blen >= sizeof(base)) blen = sizeof(base) - 1;
        memcpy(base, sig.return_type, blen);
        base[blen] = '\0';
        const char* c_base = get_c_type(base);
        const char* dims = bracket;
        
        char c_params[256] = {0};
        translator_convert_params(translator, sig.params, c_params, sizeof(c_params));
        
        char out_params[512] = {0};
        if (strlen(sig.params) > 0 && strcmp(c_params, "void") != 0) {
            snprintf(out_params, sizeof(out_params), "%s, %s out%s",
                     c_params, c_base, dims);
        } else {
            snprintf(out_params, sizeof(out_params), "%s out%s", c_base, dims);
        }
        translator_output_function_signature(translator, "void", sig.func_name, out_params);
        
        if (translator->array_return_count < HUST_MAX_ARRAY_RETURNS) {
            ArrayReturnFunc* ar = &translator->array_returns[translator->array_return_count++];
            strncpy(ar->name, sig.func_name, sizeof(ar->name) - 1);
            strncpy(ar->dims, dims, sizeof(ar->dims) - 1);
        }
        translator->in_array_return = true;
        strncpy(translator->array_return_out, "out", sizeof(translator->array_return_out) - 1);
        return;
    }
    
    /* Convert return type */
    char ret_buf[128] = {0};
    char ret_type_buf[128] = {0};
    const char* c_return_type = translator_c_type_ex(sig.return_type, ret_type_buf,
                                                     sizeof(ret_type_buf));
    if (strchr(sig.return_type, '(')) {
        char iface[64] = {0};
        size_t in = 0;
        const char* ip = sig.return_type;
        while (*ip && *ip != '(' && in < sizeof(iface) - 1) {
            iface[in++] = *ip++;
        }
        iface[in] = '\0';
        if (translator_find_interface(translator, iface, in)) {
            snprintf(ret_buf, sizeof(ret_buf), "%s_Handle", iface);
            c_return_type = ret_buf;
        }
    }
    
    /* Convert parameters */
    char c_params[256] = {0};
    translator_convert_params(translator, sig.params, c_params, sizeof(c_params));
    translator_register_string_params(translator, sig.params);
    translator_register_array_params(translator, sig.params);
    translator_register_class_params(translator, sig.params);
    
    /* Output function signature */
    translator_output_function_signature(translator, c_return_type, sig.func_name, c_params);
    if (translator_is_known_class(translator, sig.return_type, strlen(sig.return_type)) &&
        translator_class_has_deep_fields(translator, sig.return_type)) {
        strncpy(translator->current_return_deep_class, sig.return_type,
                sizeof(translator->current_return_deep_class) - 1);
        translator->current_return_deep_class[sizeof(translator->current_return_deep_class) - 1] = '\0';
    }
    translator_emit_class_param_clones(translator, sig.params);
}

/* Convert Hust C-style type casts such as (i32) to C types. */
static void translator_convert_type_casts(char* text, size_t size) {
    if (!text || size == 0) return;
    
    char out[512] = {0};
    size_t o = 0;
    size_t n = strlen(text);
    
    for (size_t i = 0; i < n && o + 1 < sizeof(out); ) {
        if (text[i] == '(') {
            const char* close = strchr(text + i + 1, ')');
            if (close) {
                size_t tlen = (size_t)(close - (text + i + 1));
                if (tlen > 0 && tlen < 16) {
                    char t[16] = {0};
                    memcpy(t, text + i + 1, tlen);
                    char* ts = t;
                    while (*ts == ' ' || *ts == '\t') ts++;
                    char* te = ts + strlen(ts);
                    while (te > ts && (te[-1] == ' ' || te[-1] == '\t')) *--te = '\0';
                    const char* ct = get_c_type(ts);
                    if (ct && strcmp(ct, ts) != 0) {
                        o += (size_t)snprintf(out + o, sizeof(out) - o, "(%s)", ct);
                        i = (size_t)(close - text) + 1;
                        continue;
                    }
                }
            }
        }
        out[o++] = text[i++];
    }
    
    out[o] = '\0';
    strncpy(text, out, size - 1);
    text[size - 1] = '\0';
}

static void translator_register_array(Translator* translator, const char* name,
                                      const char* elem_type, int dims, bool is_dynamic) {
    if (!translator || !name || !*name) return;
    
    for (int i = 0; i < translator->array_count; i++) {
        if (strcmp(translator->arrays[i].name, name) == 0) {
            strncpy(translator->arrays[i].elem_type, elem_type ? elem_type : "",
                    sizeof(translator->arrays[i].elem_type) - 1);
            translator->arrays[i].dims = dims;
            translator->arrays[i].is_dynamic = is_dynamic;
            return;
        }
    }
    
    if (translator->array_count >= HUST_MAX_ARRAYS) return;
    
    ArrayInfo* info = &translator->arrays[translator->array_count++];
    strncpy(info->name, name, sizeof(info->name) - 1);
    strncpy(info->elem_type, elem_type ? elem_type : "", sizeof(info->elem_type) - 1);
    info->dims = dims;
    info->is_dynamic = is_dynamic;
}

static const ArrayInfo* translator_find_array(Translator* translator, const char* name, size_t len) {
    if (!translator || !name) return NULL;
    for (int i = 0; i < translator->array_count; i++) {
        if (strlen(translator->arrays[i].name) == len &&
            strncmp(translator->arrays[i].name, name, len) == 0) {
            return &translator->arrays[i];
        }
    }
    return NULL;
}

static void translator_register_string(Translator* translator, const char* name) {
    if (!translator || !name || !*name) return;
    for (int i = 0; i < translator->string_count; i++) {
        if (strcmp(translator->strings[i].name, name) == 0) return;
    }
    if (translator->string_count >= HUST_MAX_STRINGS) return;
    strncpy(translator->strings[translator->string_count].name, name,
            sizeof(translator->strings[0].name) - 1);
    translator->string_count++;
}

static bool translator_is_string_var(Translator* translator, const char* name, size_t len) {
    if (!translator || !name) return false;
    for (int i = 0; i < translator->string_count; i++) {
        if (strlen(translator->strings[i].name) == len &&
            strncmp(translator->strings[i].name, name, len) == 0) {
            return true;
        }
    }
    return false;
}

static void translator_register_string_params(Translator* translator, const char* params) {
    if (!translator || !params) return;
    
    const char* p = params;
    while (*p) {
        const char* comma = strchr(p, ',');
        size_t len = comma ? (size_t)(comma - p) : strlen(p);
        char token[128] = {0};
        if (len >= sizeof(token)) len = sizeof(token) - 1;
        memcpy(token, p, len);
        token[len] = '\0';
        
        char* s = token;
        while (*s == ' ' || *s == '\t') s++;
        if (strncmp(s, "String ", 7) == 0) {
            char* name = s + 7;
            while (*name == ' ' || *name == '\t') name++;
            char* end = name;
            while (*end && *end != ' ' && *end != '\t') end++;
            *end = '\0';
            translator_register_string(translator, name);
        }
        
        if (!comma) break;
        p = comma + 1;
    }
}

static void translator_register_array_params(Translator* translator, const char* params) {
    if (!translator || !params) return;
    
    const char* p = params;
    while (*p) {
        const char* comma = strchr(p, ',');
        size_t len = comma ? (size_t)(comma - p) : strlen(p);
        char token[128] = {0};
        if (len >= sizeof(token)) len = sizeof(token) - 1;
        memcpy(token, p, len);
        token[len] = '\0';
        
        char* s = token;
        while (*s == ' ' || *s == '\t') s++;
        char* bracket = strchr(s, '[');
        if (bracket) {
            char base[32] = {0};
            size_t blen = (size_t)(bracket - s);
            if (blen >= sizeof(base)) blen = sizeof(base) - 1;
            memcpy(base, s, blen);
            base[blen] = '\0';
            
            char* last = strrchr(s, ']');
            char* name = last ? last + 1 : bracket;
            while (*name == ' ' || *name == '\t') name++;
            char* name_end = name;
            while (*name_end && *name_end != ' ' && *name_end != '\t') name_end++;
            *name_end = '\0';
            
            int dims = 0;
            for (char* q = bracket; *q; q++) {
                if (*q == '[') dims++;
            }
            bool is_dynamic = strstr(bracket, "[]") != NULL;
            if (name[0]) {
                translator_register_array(translator, name, base, dims, is_dynamic);
            }
        }
        
        if (!comma) break;
        p = comma + 1;
    }
}

static void translator_make_vec_type(const char* base, int dims,
                                     char* out, size_t out_size) {
    if (!out || out_size == 0) return;
    out[0] = '\0';
    for (int i = 0; i < dims; i++) {
        strncat(out, "HustVec_", out_size - strlen(out) - 1);
    }
    strncat(out, base ? base : "i32", out_size - strlen(out) - 1);
}

/* Resolve a variable or a var.data[i] chain to its remaining dimension count. */
static bool translator_resolve_array_expr(Translator* translator, const char* obj,
                                          const ArrayInfo** out_info,
                                          int* out_remaining) {
    if (!translator || !obj || !*obj) return false;
    
    const ArrayInfo* info = translator_find_array(translator, obj, strlen(obj));
    if (info) {
        *out_info = info;
        *out_remaining = info->dims;
        return true;
    }
    
    char name[64] = {0};
    size_t n = 0;
    while (obj[n] && obj[n] != '.' && n < sizeof(name) - 1) {
        name[n] = obj[n];
        n++;
    }
    name[n] = '\0';
    
    info = translator_find_array(translator, name, n);
    if (!info) return false;
    
    int levels = 0;
    const char* p = obj + n;
    while (strncmp(p, ".data[", 6) == 0) {
        const char* close = strchr(p + 6, ']');
        if (!close) break;
        levels++;
        p = close + 1;
    }
    
    if (levels <= 0 || levels >= info->dims) return false;
    *out_info = info;
    *out_remaining = info->dims - levels;
    return true;
}

static void translator_register_object(Translator* translator, const char* name,
                                       const char* class_name) {
    if (!translator || !name || !class_name || !*name) return;
    for (int i = 0; i < translator->object_count; i++) {
        if (strcmp(translator->objects[i].name, name) == 0) {
            strncpy(translator->objects[i].class_name, class_name,
                    sizeof(translator->objects[i].class_name) - 1);
            return;
        }
    }
    if (translator->object_count >= HUST_MAX_OBJECTS) return;
    strncpy(translator->objects[translator->object_count].name, name,
            sizeof(translator->objects[0].name) - 1);
    strncpy(translator->objects[translator->object_count].class_name, class_name,
            sizeof(translator->objects[0].class_name) - 1);
    translator->object_count++;
}

static const char* translator_find_object_class(Translator* translator,
                                                const char* name, size_t len) {
    if (!translator || !name) return NULL;
    for (int i = 0; i < translator->object_count; i++) {
        if (strlen(translator->objects[i].name) == len &&
            strncmp(translator->objects[i].name, name, len) == 0) {
            return translator->objects[i].class_name;
        }
    }
    return NULL;
}

static void translator_register_class(Translator* translator, const char* name,
                                      const char* parent) {
    if (!translator || !name || !*name) return;
    for (int i = 0; i < translator->class_count; i++) {
        if (strcmp(translator->classes[i].name, name) == 0) {
            strncpy(translator->classes[i].parent, parent ? parent : "",
                    sizeof(translator->classes[i].parent) - 1);
            return;
        }
    }
    if (translator->class_count >= HUST_MAX_CLASSES) return;
    ClassInfo* info = &translator->classes[translator->class_count++];
    memset(info, 0, sizeof(*info));
    strncpy(info->name, name, sizeof(info->name) - 1);
    strncpy(info->parent, parent ? parent : "", sizeof(info->parent) - 1);
    info->is_enum = false;
    info->field_count = 0;
}

static void translator_register_enum(Translator* translator, const char* name) {
    if (!translator || !name || !*name) return;
    translator_register_class(translator, name, NULL);
    for (int i = 0; i < translator->class_count; i++) {
        if (strcmp(translator->classes[i].name, name) == 0) {
            translator->classes[i].is_enum = true;
            return;
        }
    }
}

static bool translator_is_enum_name(Translator* translator, const char* name, size_t len) {
    if (!translator || !name) return false;
    for (int i = 0; i < translator->class_count; i++) {
        if (translator->classes[i].is_enum &&
            strlen(translator->classes[i].name) == len &&
            strncmp(translator->classes[i].name, name, len) == 0) {
            return true;
        }
    }
    return false;
}

static const char* translator_class_parent(Translator* translator,
                                           const char* name, size_t len) {
    if (!translator || !name) return NULL;
    for (int i = 0; i < translator->class_count; i++) {
        if (strlen(translator->classes[i].name) == len &&
            strncmp(translator->classes[i].name, name, len) == 0) {
            return translator->classes[i].parent[0] ? translator->classes[i].parent : NULL;
        }
    }
    return NULL;
}

static bool translator_is_known_class(Translator* translator, const char* name, size_t len) {
    if (!translator || !name) return false;
    for (int i = 0; i < translator->class_count; i++) {
        if (strlen(translator->classes[i].name) == len &&
            strncmp(translator->classes[i].name, name, len) == 0) {
            return true;
        }
    }
    return false;
}

static ClassInfo* translator_find_class_info(Translator* translator,
                                             const char* name, size_t len) {
    if (!translator || !name) return NULL;
    for (int i = 0; i < translator->class_count; i++) {
        if (strlen(translator->classes[i].name) == len &&
            strncmp(translator->classes[i].name, name, len) == 0) {
            return &translator->classes[i];
        }
    }
    return NULL;
}

static void translator_add_class_field(Translator* translator, const char* class_name,
                                       const char* name, const char* base_type,
                                       const char* dims, int dim_count, bool is_dynamic) {
    if (!translator || !class_name || !name || !*name) return;
    ClassInfo* cls = translator_find_class_info(translator, class_name, strlen(class_name));
    if (!cls || cls->field_count >= HUST_MAX_CLASS_FIELDS) return;
    ClassFieldInfo* f = &cls->fields[cls->field_count++];
    memset(f, 0, sizeof(*f));
    strncpy(f->name, name, sizeof(f->name) - 1);
    strncpy(f->base_type, base_type ? base_type : "", sizeof(f->base_type) - 1);
    strncpy(f->dims, dims ? dims : "", sizeof(f->dims) - 1);
    f->dim_count = dim_count;
    f->is_dynamic = is_dynamic;
}

static const ClassFieldInfo* translator_find_class_field(Translator* translator,
                                                         const char* class_name,
                                                         const char* field) {
    if (!translator || !class_name || !field) return NULL;
    ClassInfo* cls = translator_find_class_info(translator, class_name, strlen(class_name));
    if (!cls) return NULL;
    for (int i = 0; i < cls->field_count; i++) {
        if (strcmp(cls->fields[i].name, field) == 0) return &cls->fields[i];
    }
    return NULL;
}

/* True when a class needs a deep copy: a dynamic-array field, or a parent that
 * needs one. Scalar fields and String pointers copy by value already. */
static bool translator_class_has_deep_fields(Translator* translator, const char* class_name) {
    if (!translator || !class_name || !*class_name) return false;
    ClassInfo* cls = translator_find_class_info(translator, class_name, strlen(class_name));
    if (!cls) return false;
    for (int i = 0; i < cls->field_count; i++) {
        if (cls->fields[i].is_dynamic) return true;
    }
    if (cls->parent[0] && strcmp(cls->parent, class_name) != 0) {
        return translator_class_has_deep_fields(translator, cls->parent);
    }
    return false;
}

/* All brackets in dims are empty: i32[] / i32[][] rather than i32[4]. */
static bool translator_dims_all_dynamic(const char* dims, int* count_out) {
    if (count_out) *count_out = 0;
    if (!dims || !*dims) return false;
    int count = 0;
    const char* p = dims;
    while (*p) {
        if (*p != '[') return false;
        const char* close = strchr(p, ']');
        if (!close || close != p + 1) return false;
        count++;
        p = close + 1;
    }
    if (count_out) *count_out = count;
    return count > 0;
}

static int translator_count_dims(const char* dims) {
    if (!dims) return 0;
    int count = 0;
    for (const char* p = dims; *p; p++) {
        if (*p == '[' && strchr(p, ']')) count++;
    }
    return count;
}

/* Net '{' minus '}' on a line, ignoring string/char literals and // comments. */static int translator_line_brace_delta(const char* line) {
    if (!line) return 0;
    int delta = 0;
    bool in_string = false;
    bool in_char = false;
    for (const char* p = line; *p; p++) {
        if (in_string) {
            if (*p == '\\' && p[1]) { p++; continue; }
            if (*p == '"') in_string = false;
            continue;
        }
        if (in_char) {
            if (*p == '\\' && p[1]) { p++; continue; }
            if (*p == '\'') in_char = false;
            continue;
        }
        if (*p == '"') { in_string = true; continue; }
        if (*p == '\'') { in_char = true; continue; }
        if (*p == '/' && p[1] == '/') break;
        if (*p == '{') delta++;
        else if (*p == '}') delta--;
    }
    return delta;
}

/* Register class-typed parameters in the object table.
 *
 * `p.method()` is rewritten to `Type_method(&p, ...)`, and the type comes from
 * that table. Without this, a parameter was never found there and the call
 * fell back to the parameter name as the prefix (`zz.bump()` -> `Zz_bump`),
 * which does not link.
 */
static void translator_register_class_params(Translator* translator, const char* params) {
    if (!translator || !params) return;

    const char* p = params;
    while (*p) {
        const char* comma = strchr(p, ',');
        size_t len = comma ? (size_t)(comma - p) : strlen(p);
        char token[128] = {0};
        if (len >= sizeof(token)) len = sizeof(token) - 1;
        memcpy(token, p, len);
        token[len] = '\0';

        char* s = token;
        while (*s == ' ' || *s == '\t') s++;

        /* Type token: everything up to the first space or '['. */
        char* name = s;
        while (*name && *name != ' ' && *name != '\t' && *name != '[') name++;
        size_t type_len = (size_t)(name - s);

        while (*name == ' ' || *name == '\t') name++;
        char* name_end = name;
        while (*name_end && *name_end != ' ' && *name_end != '\t') name_end++;
        *name_end = '\0';

        if (type_len > 0 && name[0] && type_len < sizeof(token)) {
            char type_buf[64] = {0};
            if (type_len >= sizeof(type_buf)) type_len = sizeof(type_buf) - 1;
            memcpy(type_buf, s, type_len);
            type_buf[type_len] = '\0';
            if (translator_is_known_class(translator, type_buf, type_len)) {
                translator_register_object(translator, name, type_buf);
            }
        }

        if (!comma) break;
        p = comma + 1;
    }
}

static InterfaceInfo* translator_register_interface(Translator* translator, const char* name) {
    if (!translator || !name || !*name) return NULL;
    for (int i = 0; i < translator->interface_count; i++) {
        if (strcmp(translator->interfaces[i].name, name) == 0) {
            return &translator->interfaces[i];
        }
    }
    if (translator->interface_count >= HUST_MAX_INTERFACES) return NULL;
    InterfaceInfo* info = &translator->interfaces[translator->interface_count++];
    memset(info, 0, sizeof(*info));
    strncpy(info->name, name, sizeof(info->name) - 1);
    return info;
}

static InterfaceInfo* translator_find_interface(Translator* translator,
                                                const char* name, size_t len) {
    if (!translator || !name) return NULL;
    for (int i = 0; i < translator->interface_count; i++) {
        if (strlen(translator->interfaces[i].name) == len &&
            strncmp(translator->interfaces[i].name, name, len) == 0) {
            return &translator->interfaces[i];
        }
    }
    return NULL;
}

static void translator_set_class_interface(Translator* translator, const char* cls,
                                           const char* iface) {
    if (!translator || !cls) return;
    for (int i = 0; i < translator->class_count; i++) {
        if (strcmp(translator->classes[i].name, cls) == 0) {
            strncpy(translator->classes[i].interface_name, iface ? iface : "",
                    sizeof(translator->classes[i].interface_name) - 1);
            return;
        }
    }
}

static const char* translator_class_interface(Translator* translator,
                                              const char* cls, size_t len) {
    if (!translator || !cls) return NULL;
    for (int i = 0; i < translator->class_count; i++) {
        if (strlen(translator->classes[i].name) == len &&
            strncmp(translator->classes[i].name, cls, len) == 0) {
            return translator->classes[i].interface_name[0]
                       ? translator->classes[i].interface_name : NULL;
        }
    }
    return NULL;
}

static void translator_register_iface_var(Translator* translator, const char* name,
                                          const char* iface) {
    if (!translator || !name || !iface || !*name) return;
    for (int i = 0; i < translator->iface_var_count; i++) {
        if (strcmp(translator->iface_vars[i].name, name) == 0) {
            strncpy(translator->iface_vars[i].interface_name, iface,
                    sizeof(translator->iface_vars[i].interface_name) - 1);
            return;
        }
    }
    if (translator->iface_var_count >= HUST_MAX_IFACE_VARS) return;
    strncpy(translator->iface_vars[translator->iface_var_count].name, name,
            sizeof(translator->iface_vars[0].name) - 1);
    strncpy(translator->iface_vars[translator->iface_var_count].interface_name, iface,
            sizeof(translator->iface_vars[0].interface_name) - 1);
    translator->iface_var_count++;
}

static const char* translator_find_iface_var(Translator* translator,
                                             const char* name, size_t len) {
    if (!translator || !name) return NULL;
    for (int i = 0; i < translator->iface_var_count; i++) {
        if (strlen(translator->iface_vars[i].name) == len &&
            strncmp(translator->iface_vars[i].name, name, len) == 0) {
            return translator->iface_vars[i].interface_name;
        }
    }
    return NULL;
}

static bool translator_find_array_return(Translator* translator, const char* name,
                                         size_t len, char* dims, size_t dims_size) {
    if (!translator || !name) return false;
    for (int i = 0; i < translator->array_return_count; i++) {
        if (strlen(translator->array_returns[i].name) == len &&
            strncmp(translator->array_returns[i].name, name, len) == 0) {
            if (dims && dims_size > 0) {
                strncpy(dims, translator->array_returns[i].dims, dims_size - 1);
                dims[dims_size - 1] = '\0';
            }
            return true;
        }
    }
    return false;
}

static void translator_register_module(Translator* translator, const char* name) {
    if (!translator || !name || !*name) return;
    for (int i = 0; i < translator->module_count; i++) {
        if (strcmp(translator->modules[i].name, name) == 0) return;
    }
    if (translator->module_count >= HUST_MAX_MODULES) return;
    strncpy(translator->modules[translator->module_count].name, name,
            sizeof(translator->modules[0].name) - 1);
    translator->module_count++;
}

static bool translator_is_module(Translator* translator, const char* name, size_t len) {
    if (!translator || !name) return false;
    for (int i = 0; i < translator->module_count; i++) {
        if (strlen(translator->modules[i].name) == len &&
            strncmp(translator->modules[i].name, name, len) == 0) {
            return true;
        }
    }
    return false;
}

/* Rewrite module.func / module.Class to bare names in a combined C file. */
static bool translator_rewrite_module_prefixes(Translator* translator,
                                               const char* text,
                                               char* out, size_t out_size) {
    if (!translator || !text || !out || out_size == 0) return false;
    size_t o = 0;
    bool changed = false;
    const char* p = text;
    while (*p && o + 1 < out_size) {
        if (*p == '"') {
            out[o++] = *p++;
            while (*p && o + 1 < out_size) {
                if (*p == '\\' && p[1]) {
                    out[o++] = *p++;
                    if (o + 1 < out_size) out[o++] = *p++;
                } else if (*p == '"') {
                    out[o++] = *p++;
                    break;
                } else {
                    out[o++] = *p++;
                }
            }
            continue;
        }
        if (isalpha((unsigned char)*p) || *p == '_') {
            char name[64] = {0};
            size_t n = 0;
            while ((isalnum((unsigned char)*p) || *p == '_') && n < sizeof(name) - 1) {
                name[n++] = *p++;
            }
            name[n] = '\0';
            if (*p == '.' && translator_is_module(translator, name, n)) {
                const char* q = p + 1;
                char item[64] = {0};
                size_t in = 0;
                while ((isalnum((unsigned char)*q) || *q == '_') && in < sizeof(item) - 1) {
                    item[in++] = *q++;
                }
                if (in > 0) {
                    o += (size_t)snprintf(out + o, out_size - o, "%s", item);
                    changed = true;
                    p = q;
                    continue;
                }
            }
            o += (size_t)snprintf(out + o, out_size - o, "%s", name);
            continue;
        }
        out[o++] = *p++;
    }
    out[o] = '\0';
    return changed;
}

/* Rewrite array accesses outside strings. Dynamic arrays use .data[idx]. */
static bool translator_rewrite_array_accesses(Translator* translator,
                                              const char* line,
                                              char* out, size_t out_size) {
    if (!translator || !line || !out || out_size == 0) return false;
    
    size_t o = 0;
    bool changed = false;
    const char* p = line;
    
    while (*p && o + 1 < out_size) {
        if (*p == '"') {
            out[o++] = *p++;
            while (*p && o + 1 < out_size) {
                if (*p == '\\' && p[1]) {
                    out[o++] = *p++;
                    if (o + 1 < out_size) out[o++] = *p++;
                } else if (*p == '"') {
                    out[o++] = *p++;
                    break;
                } else {
                    out[o++] = *p++;
                }
            }
            continue;
        }
        
        if (*p == '/' && p[1] == '/') {
            while (*p && o + 1 < out_size) out[o++] = *p++;
            break;
        }
        
        if (isalpha((unsigned char)*p) || *p == '_') {
            char name[64] = {0};
            size_t n = 0;
            while ((isalnum((unsigned char)*p) || *p == '_') && n < sizeof(name) - 1) {
                name[n++] = *p++;
            }
            name[n] = '\0';
            
            const char* bracket = p;
            while (*bracket == ' ' || *bracket == '\t') bracket++;
            
            const ArrayInfo* info = translator_find_array(translator, name, n);
            if (info && *bracket == '[') {
                p = bracket;
                o += (size_t)snprintf(out + o, out_size - o, "%s", name);
                if (info->is_dynamic) changed = true;
                
                int level = 0;
                while (*p == '[' && o + 1 < out_size) {
                    const char* close = strchr(p + 1, ']');
                    if (!close) break;
                    if (info->is_dynamic) {
                        o += (size_t)snprintf(out + o, out_size - o, ".data");
                    }
                    o += (size_t)snprintf(out + o, out_size - o, "[%.*s]",
                                          (int)(close - (p + 1)), p + 1);
                    p = close + 1;
                    level++;
                    if (level >= info->dims) break;
                }
                continue;
            }
            
            o += (size_t)snprintf(out + o, out_size - o, "%s", name);
            continue;
        }
        
        out[o++] = *p++;
    }
    
    out[o] = '\0';
    return changed;
}

/* Rewrite .len() calls on declared arrays. */
static bool translator_rewrite_len_calls(Translator* translator,
                                         const char* text,
                                         char* out, size_t out_size) {
    if (!translator || !text || !out || out_size == 0) return false;
    
    size_t o = 0;
    bool changed = false;
    const char* p = text;
    
    while (*p && o + 1 < out_size) {
        if (*p == '"') {
            out[o++] = *p++;
            while (*p && o + 1 < out_size) {
                if (*p == '\\' && p[1]) {
                    out[o++] = *p++;
                    if (o + 1 < out_size) out[o++] = *p++;
                } else if (*p == '"') {
                    out[o++] = *p++;
                    break;
                } else {
                    out[o++] = *p++;
                }
            }
            continue;
        }
        
        if (isalpha((unsigned char)*p) || *p == '_') {
            char name[64] = {0};
            size_t n = 0;
            while ((isalnum((unsigned char)*p) || *p == '_') && n < sizeof(name) - 1) {
                name[n++] = *p++;
            }
            name[n] = '\0';
            
            const char* q = p;
            while (*q == ' ' || *q == '\t') q++;
            
            /* String element inside a dynamic array: a.data[i].len() */
            if (strncmp(q, ".data[", 6) == 0) {
                const char* close = strchr(q + 6, ']');
                if (close) {
                    const char* r = close + 1;
                    while (*r == ' ' || *r == '\t') r++;
                    if (strncmp(r, ".len", 4) == 0) {
                        const char* z = r + 4;
                        while (*z == ' ' || *z == '\t') z++;
                        if (*z == '(' && *(z + 1) == ')') {
                            const ArrayInfo* info = translator_find_array(translator, name, n);
                            if (info && info->is_dynamic) {
                                int remaining = info->dims - 1;
                                if (remaining >= 1) {
                                    char vec_type[128] = {0};
                                    translator_make_vec_type(info->elem_type, remaining,
                                                             vec_type, sizeof(vec_type));
                                    o += (size_t)snprintf(out + o, out_size - o,
                                                          "%s_len(&%s.data[%.*s])",
                                                          vec_type, name,
                                                          (int)(close - (q + 6)), q + 6);
                                    changed = true;
                                    p = z + 2;
                                    continue;
                                }
                                if (strcmp(info->elem_type, "String") == 0) {
                                    o += (size_t)snprintf(out + o, out_size - o,
                                                          "HustString_len(%s.data[%.*s])",
                                                          name, (int)(close - (q + 6)), q + 6);
                                    changed = true;
                                    p = z + 2;
                                    continue;
                                }
                            }
                        }
                    }
                }
            }
            
            if (strncmp(q, ".len", 4) == 0) {
                const char* r = q + 4;
                while (*r == ' ' || *r == '\t') r++;
                if (*r == '(' && *(r + 1) == ')') {
                    const ArrayInfo* info = translator_find_array(translator, name, n);
                    if (info) {
                        if (info->is_dynamic) {
                            char vec_type[128] = {0};
                            translator_make_vec_type(info->elem_type, info->dims,
                                                     vec_type, sizeof(vec_type));
                            o += (size_t)snprintf(out + o, out_size - o,
                                                  "%s_len(&%s)",
                                                  vec_type, name);
                        } else {
                            o += (size_t)snprintf(out + o, out_size - o,
                                                  "(sizeof(%s)/sizeof(%s[0]))",
                                                  name, name);
                        }
                        changed = true;
                        p = r + 2;
                        continue;
                    }
                    if (translator_is_string_var(translator, name, n)) {
                        o += (size_t)snprintf(out + o, out_size - o,
                                              "HustString_len(%s)", name);
                        changed = true;
                        p = r + 2;
                        continue;
                    }
                }
            }
            
            o += (size_t)snprintf(out + o, out_size - o, "%s", name);
            continue;
        }
        
        out[o++] = *p++;
    }
    
    out[o] = '\0';
    return changed;
}

/* Rewrite ==/!= between String variables and literals. */
static bool translator_rewrite_string_comparisons(Translator* translator,
                                                  const char* text,
                                                  char* out, size_t out_size) {
    if (!translator || !text || !out || out_size == 0) return false;
    
    size_t o = 0;
    bool changed = false;
    const char* p = text;
    
    while (*p && o + 1 < out_size) {
        if (*p == '"') {
            out[o++] = *p++;
            while (*p && o + 1 < out_size) {
                if (*p == '\\' && p[1]) {
                    out[o++] = *p++;
                    if (o + 1 < out_size) out[o++] = *p++;
                } else if (*p == '"') {
                    out[o++] = *p++;
                    break;
                } else {
                    out[o++] = *p++;
                }
            }
            continue;
        }
        
        if (isalpha((unsigned char)*p) || *p == '_') {
            char name[64] = {0};
            size_t n = 0;
            while ((isalnum((unsigned char)*p) || *p == '_') && n < sizeof(name) - 1) {
                name[n++] = *p++;
            }
            name[n] = '\0';
            
            if (translator_is_string_var(translator, name, n)) {
                const char* q = p;
                while (*q == ' ' || *q == '\t') q++;
                bool is_eq = (q[0] == '=' && q[1] == '=');
                bool is_ne = (q[0] == '!' && q[1] == '=');
                if (is_eq || is_ne) {
                    const char* rhs = q + 2;
                    while (*rhs == ' ' || *rhs == '\t') rhs++;
                    
                    if (*rhs == '"') {
                        const char* end = rhs + 1;
                        while (*end && *end != '"') {
                            if (*end == '\\' && end[1]) end += 2;
                            else end++;
                        }
                        if (*end == '"') {
                            o += (size_t)snprintf(out + o, out_size - o,
                                                  "%sHustString_equals_cstr(%s, %.*s)",
                                                  is_ne ? "!" : "", name,
                                                  (int)(end - rhs + 1), rhs);
                            changed = true;
                            p = end + 1;
                            continue;
                        }
                    } else if (isalpha((unsigned char)*rhs) || *rhs == '_') {
                        char other[64] = {0};
                        size_t m = 0;
                        const char* r = rhs;
                        while ((isalnum((unsigned char)*r) || *r == '_') && m < sizeof(other) - 1) {
                            other[m++] = *r++;
                        }
                        other[m] = '\0';
                        if (translator_is_string_var(translator, other, m)) {
                            o += (size_t)snprintf(out + o, out_size - o,
                                                  "%sHustString_equals(%s, %s)",
                                                  is_ne ? "!" : "", name, other);
                            changed = true;
                            p = r;
                            continue;
                        }
                    }
                }
            }
            
            o += (size_t)snprintf(out + o, out_size - o, "%s", name);
            continue;
        }
        
        out[o++] = *p++;
    }
    
    out[o] = '\0';
    return changed;
}

static bool translator_contains_top_level_plus(const char* text) {
    if (!text) return false;
    bool in_string = false;
    bool escaped = false;
    int depth = 0;
    for (const char* p = text; *p; p++) {
        if (in_string) {
            if (escaped) escaped = false;
            else if (*p == '\\') escaped = true;
            else if (*p == '"') in_string = false;
            continue;
        }
        if (*p == '"') { in_string = true; continue; }
        if (*p == '(') depth++;
        else if (*p == ')') { if (depth > 0) depth--; }
        else if (*p == '+' && depth == 0) return true;
    }
    return false;
}

static void translator_string_operand(const char* op, char* out, size_t out_size) {
    if (!op || !out || out_size == 0) return;
    if (op[0] == '"') {
        snprintf(out, out_size, "HustString_new(%s)", op);
    } else {
        strncpy(out, op, out_size - 1);
        out[out_size - 1] = '\0';
    }
}

static bool translator_build_concat_expr(const char* expr, char* out, size_t out_size) {
    if (!expr || !out || out_size == 0) return false;
    
    char ops[8][128] = {{0}};
    int count = 0;
    int start = 0;
    bool in_string = false;
    bool escaped = false;
    int depth = 0;
    int len = (int)strlen(expr);
    
    for (int i = 0; i <= len; i++) {
        char c = expr[i];
        if (in_string) {
            if (escaped) escaped = false;
            else if (c == '\\') escaped = true;
            else if (c == '"') in_string = false;
            continue;
        }
        if (c == '"') { in_string = true; continue; }
        if (c == '(') { depth++; continue; }
        if (c == ')') { if (depth > 0) depth--; continue; }
        
        if ((c == '+' && depth == 0) || c == '\0') {
            if (count >= 8) return false;
            int seg_len = i - start;
            if (seg_len >= (int)sizeof(ops[0])) seg_len = (int)sizeof(ops[0]) - 1;
            memcpy(ops[count], expr + start, (size_t)seg_len);
            ops[count][seg_len] = '\0';
            
            char* s = ops[count];
            while (*s == ' ' || *s == '\t') s++;
            char* e = s + strlen(s);
            while (e > s && (e[-1] == ' ' || e[-1] == '\t')) *--e = '\0';
            memmove(ops[count], s, strlen(s) + 1);
            count++;
            start = i + 1;
        }
    }
    
    if (count < 2) return false;
    
    char acc[512] = {0};
    translator_string_operand(ops[0], acc, sizeof(acc));
    for (int i = 1; i < count; i++) {
        char operand[160] = {0};
        char next[512] = {0};
        translator_string_operand(ops[i], operand, sizeof(operand));
        snprintf(next, sizeof(next), "HustString_concat(%s, %s)", acc, operand);
        strncpy(acc, next, sizeof(acc) - 1);
        acc[sizeof(acc) - 1] = '\0';
    }
    
    strncpy(out, acc, out_size - 1);
    out[out_size - 1] = '\0';
    return true;
}

/* Rewrite obj.method(args) for known class objects. */
static bool translator_rewrite_object_method_calls(Translator* translator,
                                                   const char* text,
                                                   char* out, size_t out_size) {
    if (!translator || !text || !out || out_size == 0) return false;
    
    size_t o = 0;
    bool changed = false;
    const char* p = text;
    
    while (*p && o + 1 < out_size) {
        if (*p == '"') {
            out[o++] = *p++;
            while (*p && o + 1 < out_size) {
                if (*p == '\\' && p[1]) {
                    out[o++] = *p++;
                    if (o + 1 < out_size) out[o++] = *p++;
                } else if (*p == '"') {
                    out[o++] = *p++;
                    break;
                } else {
                    out[o++] = *p++;
                }
            }
            continue;
        }
        
        if (isalpha((unsigned char)*p) || *p == '_') {
            char name[64] = {0};
            size_t n = 0;
            while ((isalnum((unsigned char)*p) || *p == '_') && n < sizeof(name) - 1) {
                name[n++] = *p++;
            }
            name[n] = '\0';
            
            const char* q = p;
            while (*q == ' ' || *q == '\t') q++;
            if (*q == '.') {
                const char* m = q + 1;
                char method[64] = {0};
                size_t mn = 0;
                while ((isalnum((unsigned char)*m) || *m == '_') && mn < sizeof(method) - 1) {
                    method[mn++] = *m++;
                }
                method[mn] = '\0';
                const char* r = m;
                while (*r == ' ' || *r == '\t') r++;
                
                const char* cls = translator_find_object_class(translator, name, n);
                bool reserved = (strcmp(method, "len") == 0 ||
                                 strcmp(method, "push") == 0 ||
                                 strcmp(method, "pop") == 0 ||
                                 strcmp(method, "replaceit") == 0 ||
                                 strcmp(method, "moveit") == 0 ||
                                 strcmp(method, "clone") == 0 ||
                                 strcmp(method, "to_string") == 0);
                
                /* B5 explicit forms: .clone() asks for a copy, .moveit() hands
                 * the value over. For a plain C struct both reduce to the
                 * expression itself; a class with dynamic-array fields needs
                 * an explicit deep copy for .clone() and no copy for .moveit(). */
                if (cls && (strcmp(method, "clone") == 0 || strcmp(method, "moveit") == 0) &&
                    *r == '(') {
                    const char* close = r + 1;
                    int depth = 1;
                    while (*close && depth > 0) {
                        if (*close == '(') depth++;
                        else if (*close == ')') depth--;
                        close++;
                    }
                    bool deep = translator_class_has_deep_fields(translator, cls);
                    if (strcmp(method, "clone") == 0 && deep) {
                        o += (size_t)snprintf(out + o, out_size - o, "%s_clone(%s)", cls, name);
                    } else if (strcmp(method, "moveit") == 0 && deep) {
                        o += (size_t)snprintf(out + o, out_size - o, "HUST_MOVE_VALUE(%s)", name);
                    } else {
                        o += (size_t)snprintf(out + o, out_size - o, "%s", name);
                    }
                    changed = true;
                    p = close;
                    continue;
                }
                
                /* Parent member call: obj.Parent.method(args) */
                if (cls && *r == '.') {
                    const char* m2 = r + 1;
                    char method2[64] = {0};
                    size_t m2n = 0;
                    while ((isalnum((unsigned char)*m2) || *m2 == '_') &&
                           m2n < sizeof(method2) - 1) {
                        method2[m2n++] = *m2++;
                    }
                    method2[m2n] = '\0';
                    const char* r2 = m2;
                    while (*r2 == ' ' || *r2 == '\t') r2++;
                    const char* parent = translator_class_parent(translator, cls, strlen(cls));
                    if (parent && strcmp(parent, method) == 0 && *r2 == '(') {
                        const char* close = r2 + 1;
                        int depth = 1;
                        while (*close && depth > 0) {
                            if (*close == '(') depth++;
                            else if (*close == ')') depth--;
                            close++;
                        }
                        size_t args_len = (size_t)((close - 1) - (r2 + 1));
                        if (args_len > 0) {
                            o += (size_t)snprintf(out + o, out_size - o,
                                                  "%s_%s(&%s.%s, %.*s)",
                                                  parent, method2, name, method,
                                                  (int)args_len, r2 + 1);
                        } else {
                            o += (size_t)snprintf(out + o, out_size - o,
                                                  "%s_%s(&%s.%s)",
                                                  parent, method2, name, method);
                        }
                        changed = true;
                        p = close;
                        continue;
                    }
                }
                
                if (cls && !reserved && *r == '(') {
                    const char* close = r + 1;
                    int depth = 1;
                    while (*close && depth > 0) {
                        if (*close == '(') depth++;
                        else if (*close == ')') depth--;
                        close++;
                    }
                    size_t args_len = (size_t)((close - 1) - (r + 1));
                    if (args_len > 0) {
                        o += (size_t)snprintf(out + o, out_size - o,
                                              "%s_%s(&%s, %.*s)",
                                              cls, method, name,
                                              (int)args_len, r + 1);
                    } else {
                        o += (size_t)snprintf(out + o, out_size - o,
                                              "%s_%s(&%s)", cls, method, name);
                    }
                    changed = true;
                    p = close;
                    continue;
                }
            }
            
            o += (size_t)snprintf(out + o, out_size - o, "%s", name);
            continue;
        }
        
        out[o++] = *p++;
    }
    
    out[o] = '\0';
    return changed;
}

/* Rewrite Enum.Member to Enum_Member. */
static bool translator_rewrite_enum_members(Translator* translator,
                                            const char* text,
                                            char* out, size_t out_size) {
    if (!translator || !text || !out || out_size == 0) return false;
    
    size_t o = 0;
    bool changed = false;
    const char* p = text;
    while (*p && o + 1 < out_size) {
        if (*p == '"') {
            out[o++] = *p++;
            while (*p && o + 1 < out_size) {
                if (*p == '\\' && p[1]) {
                    out[o++] = *p++;
                    if (o + 1 < out_size) out[o++] = *p++;
                } else if (*p == '"') {
                    out[o++] = *p++;
                    break;
                } else {
                    out[o++] = *p++;
                }
            }
            continue;
        }
        
        if (isalpha((unsigned char)*p) || *p == '_') {
            char name[64] = {0};
            size_t n = 0;
            while ((isalnum((unsigned char)*p) || *p == '_') && n < sizeof(name) - 1) {
                name[n++] = *p++;
            }
            name[n] = '\0';
            
            if (*p == '.' && translator_is_enum_name(translator, name, n)) {
                const char* m = p + 1;
                char member[64] = {0};
                size_t mn = 0;
                while ((isalnum((unsigned char)*m) || *m == '_') && mn < sizeof(member) - 1) {
                    member[mn++] = *m++;
                }
                if (mn > 0) {
                    o += (size_t)snprintf(out + o, out_size - o, "%s_%s", name, member);
                    changed = true;
                    p = m;
                    continue;
                }
            }
            
            o += (size_t)snprintf(out + o, out_size - o, "%s", name);
            continue;
        }
        
        out[o++] = *p++;
    }
    
    out[o] = '\0';
    return changed;
}

/* Map a Hust type with trailing pointer stars to C. */
static const char* translator_c_type_ex(const char* hust_type, char* buf, size_t buf_size) {
    if (!hust_type || !buf || buf_size == 0) return "void";
    size_t len = strlen(hust_type);
    size_t stars = 0;
    while (len > 0 && hust_type[len - 1] == '*') {
        stars++;
        len--;
    }
    while (len > 0 && (hust_type[len - 1] == ' ' || hust_type[len - 1] == '\t')) len--;
    char base[64] = {0};
    if (len >= sizeof(base)) len = sizeof(base) - 1;
    memcpy(base, hust_type, len);
    base[len] = '\0';
    snprintf(buf, buf_size, "%s", get_c_type(base));
    for (size_t i = 0; i < stars && strlen(buf) + 1 < buf_size; i++) {
        strncat(buf, "*", buf_size - strlen(buf) - 1);
    }
    return buf;
}

/* Translate variable declaration */
void translator_translate_variable(Translator* translator, ASTNode* node) {
    if (!translator || !node || !node->value) return;
    
    /* Parse: type name = value; or type name; */
    /* Also handle array: type[size] name = {init}; */
    char type[32] = {0};
    char rest[256] = {0};
    int i = 0, j = 0;
    
    /* Extract type (may include [size]) */
    while (node->value[i] && node->value[i] != ' ' && node->value[i] != '\t' && j < 31) {
        type[j++] = node->value[i++];
    }
    type[j] = '\0';
    
    /* const is a modifier; the real type follows it. */
    bool is_const_decl = false;
    if (strcmp(type, "const") == 0) {
        is_const_decl = true;
        while (node->value[i] == ' ' || node->value[i] == '\t') i++;
        j = 0;
        while (node->value[i] && node->value[i] != ' ' && node->value[i] != '\t' && j < 31) {
            type[j++] = node->value[i++];
        }
        type[j] = '\0';
    }
    
    /* Check if it's an array type like i32[5] or i32[] (dynamic) */
    char base_type[32] = {0};
    char array_dims[128] = {0};  /* Store all dimensions like [2][3][4][5] or [][] */
    bool is_array = false;
    bool is_dynamic_array = false;  /* i32[] without size */
    int array_dim_count = 0;  /* Number of dimensions */
    
    char* bracket = strchr(type, '[');
    if (bracket) {
        /* Extract base type */
        size_t base_len = bracket - type;
        strncpy(base_type, type, base_len);
        base_type[base_len] = '\0';
        
        /* Extract all dimensions [size1][size2]... or [][]... */
        char* p = bracket;
        int dims_len = 0;
        while (*p == '[') {
            char* close = strchr(p, ']');
            if (!close) break;
            
            /* Copy [size] or [] to array_dims */
            size_t dim_size = close - p + 1;
            if (dims_len + dim_size < (int)sizeof(array_dims) - 1) {
                strncpy(array_dims + dims_len, p, dim_size);
                dims_len += dim_size;
                array_dims[dims_len] = '\0';
            }
            
            /* Check if this dimension has a size */
            if (dim_size == 2) {  /* [] - no size */
                is_dynamic_array = true;
            } else {
                is_array = true;
            }
            
            array_dim_count++;
            p = close + 1;
        }
    } else {
        strncpy(base_type, type, sizeof(base_type) - 1);
    }
    
    /* Check for new expression: type var = new type[size1][size2]... */
    if (strstr(rest, "new ")) {
        /* Extract new expression dimensions */
        char* new_pos = strstr(rest, "new ");
        if (new_pos) {
            char* new_type_start = new_pos + 4;  /* Skip "new " */
            char* new_bracket = strchr(new_type_start, '[');
            if (new_bracket) {
                /* Extract all dimensions from new expression */
                char new_dims[128] = {0};
                int new_dims_len = 0;
                char* p = new_bracket;
                int new_dim_count = 0;
                while (*p == '[') {
                    char* close = strchr(p, ']');
                    if (!close) break;
                    
                    /* Copy [size] to new_dims */
                    size_t dim_size = close - p + 1;
                    if (new_dims_len + dim_size < (int)sizeof(new_dims) - 1) {
                        strncpy(new_dims + new_dims_len, p, dim_size);
                        new_dims_len += dim_size;
                        new_dims[new_dims_len] = '\0';
                    }
                    
                    new_dim_count++;
                    p = close + 1;
                }
                
                /* Update array_dims and array_dim_count with new expression dimensions */
                if (new_dim_count > 0) {
                    strcpy(array_dims, new_dims);
                    array_dim_count = new_dim_count;
                    is_array = true;
                    is_dynamic_array = false;
                }
            }
        }
    }
    
    /* Skip whitespace */
    while (node->value[i] == ' ' || node->value[i] == '\t') i++;
    
    /* Rest of line */
    strncpy(rest, &node->value[i], sizeof(rest) - 1);
    rest[sizeof(rest) - 1] = '\0';
    
    /* Convert Hust casts like (i32) to C types. */
    translator_convert_type_casts(rest, sizeof(rest));
    
    char typed_rest[512] = {0};
    translator_rewrite_type_tokens(rest, typed_rest, sizeof(typed_rest));
    strncpy(rest, typed_rest, sizeof(rest) - 1);
    rest[sizeof(rest) - 1] = '\0';
    
    /* Extract declaration name and register arrays. */
    char decl_name[64] = {0};
    int dn = 0;
    while (rest[dn] && rest[dn] != ' ' && rest[dn] != '\t' &&
           rest[dn] != '=' && rest[dn] != ';' && dn < 63) {
        decl_name[dn] = rest[dn];
        dn++;
    }
    decl_name[dn] = '\0';
    if (decl_name[0] && (is_array || is_dynamic_array)) {
        translator_register_array(translator, decl_name, base_type,
                                  array_dim_count, is_dynamic_array);
    }
    
    /* Rewrite array accesses in the initializer by array kind. */
    char rewritten_rest[512] = {0};
    translator_rewrite_array_accesses(translator, rest, rewritten_rest, sizeof(rewritten_rest));
    strncpy(rest, rewritten_rest, sizeof(rest) - 1);
    rest[sizeof(rest) - 1] = '\0';
    
    /* Rewrite .len() calls on declared arrays. */
    char rewritten_len[512] = {0};
    if (translator_rewrite_len_calls(translator, rest, rewritten_len, sizeof(rewritten_len))) {
        strncpy(rest, rewritten_len, sizeof(rest) - 1);
        rest[sizeof(rest) - 1] = '\0';
    }
    
    /* Rewrite String ==/!= comparisons. */
    char rewritten_cmp[512] = {0};
    if (translator_rewrite_string_comparisons(translator, rest, rewritten_cmp,
                                              sizeof(rewritten_cmp))) {
        strncpy(rest, rewritten_cmp, sizeof(rest) - 1);
        rest[sizeof(rest) - 1] = '\0';
    }
    
    /* Rewrite method calls on known class objects. */
    char rewritten_obj[512] = {0};
    if (translator_rewrite_object_method_calls(translator, rest, rewritten_obj,
                                               sizeof(rewritten_obj))) {
        strncpy(rest, rewritten_obj, sizeof(rest) - 1);
        rest[sizeof(rest) - 1] = '\0';
    }
    
    /* Rewrite dynamic-array field operations and String field comparisons. */
    char rewritten_fields[512] = {0};
    if (translator_rewrite_class_field_ops(translator, NULL, rest, rewritten_fields,
                                           sizeof(rewritten_fields))) {
        strncpy(rest, rewritten_fields, sizeof(rest) - 1);
        rest[sizeof(rest) - 1] = '\0';
    }
    char rewritten_class_cmp[512] = {0};
    if (translator_rewrite_class_string_comparisons(translator, NULL, rest,
                                                    rewritten_class_cmp,
                                                    sizeof(rewritten_class_cmp))) {
        strncpy(rest, rewritten_class_cmp, sizeof(rest) - 1);
        rest[sizeof(rest) - 1] = '\0';
    }
    char rewritten_str_assign[512] = {0};
    if (translator_rewrite_class_string_assign(translator, NULL, rest,
                                               rewritten_str_assign,
                                               sizeof(rewritten_str_assign))) {
        strncpy(rest, rewritten_str_assign, sizeof(rest) - 1);
        rest[sizeof(rest) - 1] = '\0';
    }

    /* Rewrite Enum.Member to Enum_Member. */
    char rewritten_enum[512] = {0};
    if (translator_rewrite_enum_members(translator, rest, rewritten_enum,
                                        sizeof(rewritten_enum))) {
        strncpy(rest, rewritten_enum, sizeof(rest) - 1);
        rest[sizeof(rest) - 1] = '\0';
    }
    
    char rewritten_ifcall[512] = {0};
    if (translator_rewrite_interface_calls(translator, rest, rewritten_ifcall,
                                           sizeof(rewritten_ifcall))) {
        strncpy(rest, rewritten_ifcall, sizeof(rest) - 1);
        rest[sizeof(rest) - 1] = '\0';
    }
    
    char rewritten_module[512] = {0};
    if (translator_rewrite_module_prefixes(translator, rest, rewritten_module,
                                           sizeof(rewritten_module))) {
        strncpy(rest, rewritten_module, sizeof(rest) - 1);
        rest[sizeof(rest) - 1] = '\0';
    }
    
    /* Compile-time integer constants become C macros (usable as array dims). */
    if (is_const_decl && !is_array && !is_dynamic_array) {
        const char* eq = strchr(rest, '=');
        if (eq) {
            char value[64] = {0};
            strncpy(value, eq + 1, sizeof(value) - 1);
            char* s = value;
            while (*s == ' ' || *s == '\t') s++;
            char* e = s + strlen(s);
            while (e > s && (e[-1] == ';' || e[-1] == ' ' || e[-1] == '\t')) *--e = '\0';
            
            bool is_int_literal = (*s != '\0');
            for (char* q = s; *q; q++) {
                if (!((*q >= '0' && *q <= '9') || (*q == '-' && q == s))) {
                    is_int_literal = false;
                    break;
                }
            }
            if (is_int_literal) {
                translator_write_indent(translator);
                fprintf(translator->output, "#define %s %s\n", decl_name, s);
                return;
            }
        }
    }
    
    /* Get C type */
    char c_type_buf[128] = {0};
    const char* c_type = translator_c_type_ex(base_type, c_type_buf, sizeof(c_type_buf));
    
    /* String declarations use the language-level HustString runtime. */
    if (strcmp(base_type, "String") == 0 && !is_array && !is_dynamic_array) {
        translator_register_string(translator, decl_name);
        
        const char* eq = strchr(rest, '=');
        if (!eq) {
            translator_write_indent(translator);
            fprintf(translator->output, "HustString* %s = NULL;\n", decl_name);
            return;
        }
        
        const char* val = eq + 1;
        while (*val == ' ' || *val == '\t') val++;
        
        char expr_trim[256] = {0};
        strncpy(expr_trim, val, sizeof(expr_trim) - 1);
        size_t trim_len = strlen(expr_trim);
        while (trim_len > 0 && (expr_trim[trim_len - 1] == ';' ||
                                expr_trim[trim_len - 1] == ' ' ||
                                expr_trim[trim_len - 1] == '\t')) {
            expr_trim[--trim_len] = '\0';
        }
        
        if (translator_contains_top_level_plus(expr_trim)) {
            char built[512] = {0};
            if (translator_build_concat_expr(expr_trim, built, sizeof(built))) {
                translator_write_indent(translator);
                fprintf(translator->output, "HustString* %s = %s;\n", decl_name, built);
                return;
            }
        }
        
        if (*val == '"') {
            const char* end = val + 1;
            while (*end && *end != '"') {
                if (*end == '\\' && end[1]) end += 2;
                else end++;
            }
            size_t lit_len = (*end == '"') ? (size_t)(end - val + 1) : strlen(val);
            translator_write_indent(translator);
            fprintf(translator->output, "HustString* %s = HustString_new(%.*s);\n",
                    decl_name, (int)lit_len, val);
            return;
        }
        
        char expr[256] = {0};
        strncpy(expr, val, sizeof(expr) - 1);
        size_t elen = strlen(expr);
        while (elen > 0 && (expr[elen - 1] == ';' || expr[elen - 1] == ' ' ||
                            expr[elen - 1] == '\t')) {
            expr[--elen] = '\0';
        }
        translator_write_indent(translator);
        fprintf(translator->output, "HustString* %s = %s;\n", decl_name, expr);
        return;
    }
    
    /* Output C declaration */
    translator_write_indent(translator);
    if (is_dynamic_array) {
        /* Dynamic array: HustVec_type name = HustVec_type_new(); (no pointer!) */
        char var_name[64] = {0};
        int k = 0;
        while (rest[k] && rest[k] != ' ' && rest[k] != '\t' && rest[k] != '=' && rest[k] != ';' && k < 63) {
            var_name[k] = rest[k];
            k++;
        }
        var_name[k] = '\0';
        
        char vec_type[128] = {0};
        translator_make_vec_type(base_type, array_dim_count, vec_type, sizeof(vec_type));
        
        /* Static slice -> dynamic array copy: i32[] b = a[0..3]; */
        const char* dotdot = strstr(rest, "..");
        if (dotdot) {
            const char* eq = strchr(rest, '=');
            const char* lb = eq ? strchr(eq, '[') : NULL;
            const char* rb = lb ? strchr(lb, ']') : NULL;
            if (eq && lb && rb && dotdot > lb && dotdot < rb) {
                char src_name[64] = {0};
                size_t sn_len = (size_t)(lb - (eq + 1));
                if (sn_len >= sizeof(src_name)) sn_len = sizeof(src_name) - 1;
                memcpy(src_name, eq + 1, sn_len);
                src_name[sn_len] = '\0';
                char* ss = src_name;
                while (*ss == ' ' || *ss == '\t') ss++;
                char* se = ss + strlen(ss);
                while (se > ss && (se[-1] == ' ' || se[-1] == '\t')) *--se = '\0';
                memmove(src_name, ss, strlen(ss) + 1);
                
                int start = atoi(lb + 1);
                int end = atoi(dotdot + 2);
                int count = end - start;
                if (count < 0) count = 0;
                
                const ArrayInfo* src = translator_find_array(translator, src_name, strlen(src_name));
                bool src_dynamic = src && src->is_dynamic;
                
                fprintf(translator->output, "%s %s = %s_new();\n",
                        vec_type, var_name, vec_type);
                translator_write_indent(translator);
                fprintf(translator->output, "for (int32_t _slice_i = 0; _slice_i < %d; _slice_i++) {\n", count);
                translator->indent_level++;
                translator_write_indent(translator);
                if (src_dynamic) {
                    fprintf(translator->output, "%s_push(&%s, %s.data[(%d) + _slice_i]);\n",
                            vec_type, var_name, src_name, start);
                } else {
                    fprintf(translator->output, "%s_push(&%s, %s[(%d) + _slice_i]);\n",
                            vec_type, var_name, src_name, start);
                }
                translator->indent_level--;
                translator_write_indent(translator);
                fprintf(translator->output, "}\n");
                return;
            }
        }
        
        const char* open = strchr(rest, '{');
        const char* close = open ? strrchr(open, '}') : NULL;
        
        fprintf(translator->output, "%s %s = %s_new();\n",
                vec_type, var_name, vec_type);
        
        if (open && close && !strchr(open + 1, '{')) {
            const char* q = open + 1;
            while (q < close) {
                const char* comma = strchr(q, ',');
                if (!comma || comma > close) comma = close;
                
                char elem[128] = {0};
                size_t elen = (size_t)(comma - q);
                if (elen >= sizeof(elem)) elen = sizeof(elem) - 1;
                memcpy(elem, q, elen);
                elem[elen] = '\0';
                
                char* s = elem;
                while (*s == ' ' || *s == '\t') s++;
                char* e = s + strlen(s);
                while (e > s && (e[-1] == ' ' || e[-1] == '\t')) *--e = '\0';
                
                if (*s) {
                    char wrapped[160] = {0};
                    if (strcmp(base_type, "String") == 0 && s[0] == '"') {
                        snprintf(wrapped, sizeof(wrapped), "HustString_new(%s)", s);
                    } else {
                        strncpy(wrapped, s, sizeof(wrapped) - 1);
                    }
                    translator_write_indent(translator);
                    fprintf(translator->output, "%s_push(&%s, %s);\n",
                            vec_type, var_name, wrapped);
                }
                
                q = comma + 1;
            }
        }
    } else if (is_array) {
        /* Static array declaration: type name[dims] = {init}; */
        char var_name[64] = {0};
        int k = 0;
        while (rest[k] && rest[k] != ' ' && rest[k] != '\t' && rest[k] != '=' && rest[k] != ';' && k < 63) {
            var_name[k] = rest[k];
            k++;
        }
        var_name[k] = '\0';
        
        /* Output: type name[dims] */
        const char* after_var = rest + k;
        const char* eq = strchr(after_var, '=');
        if (eq) {
            const char* f = eq + 1;
            while (*f == ' ' || *f == '\t') f++;
            char fname[64] = {0};
            size_t fn = 0;
            while ((isalnum((unsigned char)*f) || *f == '_') && fn < sizeof(fname) - 1) {
                fname[fn++] = *f++;
            }
            fname[fn] = '\0';
            while (*f == ' ' || *f == '\t') f++;
            if (fn > 0 && *f == '(' &&
                translator_find_array_return(translator, fname, fn, NULL, 0)) {
                fprintf(translator->output, "%s %s%s;\n", c_type, var_name, array_dims);
                translator_write_indent(translator);
                fprintf(translator->output, "%s(%s);\n", fname, var_name);
                return;
            }
        }
        
        fprintf(translator->output, "%s %s%s", c_type, var_name, array_dims);
        
        /* Add rest after variable name (initialization, etc.) */
        fprintf(translator->output, "%s", after_var);
        
        if (!strchr(after_var, ';')) {
            fprintf(translator->output, ";");
        }
        fprintf(translator->output, "\n");
    } else {
        fprintf(translator->output, "%s%s %s", is_const_decl ? "const " : "", c_type, rest);
        if (!strchr(rest, ';')) {
            fprintf(translator->output, ";");
        }
        fprintf(translator->output, "\n");
    }
}

/* ============================================
 * Expression Translation Helpers
 * ============================================ */

/* Helper: Check if line contains a function call */
/* Helper: Check if line contains a 'new' expression */
static bool translator_is_new_expression(const char* line) {
    if (!line) return false;
    
    /* Look for pattern: new ClassName() or new ClassName(args) */
    const char* p = line;
    while (*p == ' ' || *p == '\t') p++;
    
    /* Check for 'new ' keyword */
    if (strncmp(p, "new ", 4) == 0) {
        return true;
    }
    
    /* Also check for '= new ' in assignment */
    if (strstr(line, "= new ")) {
        return true;
    }
    
    return false;
}

/* Helper: Extract class name from 'new' expression */
static bool translator_extract_new_class_name(const char* line, char* class_name, size_t size) {
    if (!line || !class_name || size == 0) return false;
    
    /* Find 'new ' keyword */
    const char* new_pos = strstr(line, "new ");
    if (!new_pos) return false;
    
    /* Skip 'new ' */
    const char* p = new_pos + 4;
    while (*p == ' ' || *p == '\t') p++;
    
    /* Extract class name (identifier) */
    int j = 0;
    while (*p && (isalnum(*p) || *p == '_') && j < (int)size - 1) {
        class_name[j++] = *p++;
    }
    class_name[j] = '\0';
    
    return j > 0;
}

static bool translator_is_function_call(const char* line) {
    if (!line) return false;
    
    /* Look for pattern: identifier(...) */
    /* Skip if it's a control flow keyword */
    if (strncmp(line, "if", 2) == 0 ||
        strncmp(line, "while", 5) == 0 ||
        strncmp(line, "for", 3) == 0 ||
        strncmp(line, "return", 6) == 0 ||
        strncmp(line, "else", 4) == 0) {
        return false;
    }
    
    /* Look for identifier followed by ( */
    const char* p = line;
    while (*p) {
        /* Skip whitespace */
        while (*p == ' ' || *p == '\t') p++;
        
        /* Check for identifier start */
        if (isalpha(*p) || *p == '_') {
            /* Find end of identifier */
            const char* id_start = p;
            while (isalnum(*p) || *p == '_') p++;
            const char* id_end = p;
            
            /* Skip whitespace */
            while (*p == ' ' || *p == '\t') p++;
            
            /* Check if next char is ( */
            if (*p == '(') {
                /* Check if identifier is a type (i32, i64, etc.) */
                char identifier[32] = {0};
                size_t id_len = id_end - id_start;
                if (id_len < 32) {
                    strncpy(identifier, id_start, id_len);
                    identifier[id_len] = '\0';
                    
                    /* Not a type, so it's a function call */
                    if (get_c_type(identifier) == NULL) {
                        return true;
                    }
                }
            }
        } else {
            p++;
        }
    }
    
    return false;
}

/* Find a method-call dot outside strings and float literals. */
static const char* translator_find_method_dot(const char* line) {
    if (!line) return NULL;
    
    bool in_string = false;
    bool escaped = false;
    const char* p = line;
    
    while (*p) {
        if (in_string) {
            if (escaped) {
                escaped = false;
            } else if (*p == '\\') {
                escaped = true;
            } else if (*p == '"') {
                in_string = false;
            }
            p++;
            continue;
        }
        
        if (*p == '"') {
            in_string = true;
            p++;
            continue;
        }
        
        if (*p == '.' && p > line) {
            const char* prev = p - 1;
            const char* q = p + 1;
            
            if ((isalnum((unsigned char)*prev) || *prev == '_') &&
                (isalpha((unsigned char)*q) || *q == '_')) {
                while (isalnum((unsigned char)*q) || *q == '_') q++;
                while (*q == ' ' || *q == '\t') q++;
                if (*q == '(') return p;
            }
        }
        p++;
    }
    
    return NULL;
}

/* Helper: Check if line contains a method call (obj.method(...)) */
static bool translator_is_method_call(const char* line) {
    return translator_find_method_dot(line) != NULL;
}

/* Helper: Extract object name and method call from line */
static bool translator_extract_method_call(const char* line, char* obj_name, size_t obj_size, char* method_call, size_t method_size) {
    if (!line || !obj_name || !method_call || obj_size == 0 || method_size == 0) return false;
    
    /* Find pattern: obj.method(args) */
    const char* dot = translator_find_method_dot(line);
    if (!dot) return false;
    
    /* Extract object name (before dot) */
    const char* obj_start = line;
    while (*obj_start == ' ' || *obj_start == '\t') obj_start++;
    
    size_t obj_len = dot - obj_start;
    if (obj_len >= obj_size) obj_len = obj_size - 1;
    strncpy(obj_name, obj_start, obj_len);
    obj_name[obj_len] = '\0';
    
    /* Trim trailing whitespace from object name */
    char* obj_end = obj_name + strlen(obj_name) - 1;
    while (obj_end > obj_name && (*obj_end == ' ' || *obj_end == '\t')) {
        *obj_end = '\0';
        obj_end--;
    }
    
    /* Extract method call (after dot) */
    const char* method_start = dot + 1;
    size_t method_len = strlen(method_start);
    if (method_len >= method_size) method_len = method_size - 1;
    memcpy(method_call, method_start, method_len);
    method_call[method_len] = '\0';
    
    return true;
}

/* Helper: Convert method call to C function call */
static void translator_convert_method_call(const char* obj_name, const char* method_call, char* c_call, size_t c_call_size) {
    if (!obj_name || !method_call || !c_call || c_call_size == 0) return;
    
    /* Extract method name and args from method_call */
    char method_name[64] = {0};
    char args[256] = {0};
    
    int i = 0, j = 0;
    while (method_call[i] && method_call[i] != '(' && j < 63) {
        method_name[j++] = method_call[i++];
    }
    method_name[j] = '\0';
    
    /* Skip ( */
    if (method_call[i] == '(') i++;
    
    /* Extract args */
    j = 0;
    while (method_call[i] && method_call[i] != ')' && j < 255) {
        args[j++] = method_call[i++];
    }
    args[j] = '\0';
    
    /* Build C function call: Type_method(obj, args) */
    /* For now, we use a generic naming convention: obj_method(args) */
    /* TODO: Need type information to generate proper Type_method() call */
    if (strlen(args) > 0) {
        snprintf(c_call, c_call_size, "%s_%s(%s, %s)", obj_name, method_name, obj_name, args);
    } else {
        snprintf(c_call, c_call_size, "%s_%s(%s)", obj_name, method_name, obj_name);
    }
}

/* Helper: Check if line is an array declaration */
static bool translator_is_array_declaration(const char* line) {
    if (!line) return false;
    
    /* Look for pattern: type[N] name or type[] name */
    /* Check for [ after type */
    const char* bracket = strchr(line, '[');
    if (!bracket) return false;
    
    /* Check if it's a type declaration (starts with known type) */
    if (strncmp(line, "i32", 3) == 0 ||
        strncmp(line, "i64", 3) == 0 ||
        strncmp(line, "f32", 3) == 0 ||
        strncmp(line, "f64", 3) == 0 ||
        strncmp(line, "bool", 4) == 0 ||
        strncmp(line, "char", 4) == 0 ||
        strncmp(line, "String", 6) == 0) {
        return true;
    }
    
    return false;
}

/* Helper: Translate array declaration */
static void translator_translate_array_decl(Translator* translator, const char* line) {
    if (!translator || !line) return;
    
    /* Parse: type[N] name = {init}; or type[] name; */
    char type[32] = {0};
    char size[32] = {0};
    char rest[256] = {0};
    int i = 0, j = 0;
    
    /* Extract type */
    while (line[i] && line[i] != '[' && j < 31) {
        type[j++] = line[i++];
    }
    type[j] = '\0';
    
    /* Skip [ */
    if (line[i] == '[') i++;
    
    /* Extract size (may be empty for dynamic arrays) */
    j = 0;
    while (line[i] && line[i] != ']' && j < 31) {
        size[j++] = line[i++];
    }
    size[j] = '\0';
    
    /* Skip ] */
    if (line[i] == ']') i++;
    
    /* Rest of line */
    strncpy(rest, &line[i], sizeof(rest) - 1);
    rest[sizeof(rest) - 1] = '\0';
    
    /* Get C type */
    const char* c_type = get_c_type(type);
    
    /* Output C declaration */
    translator_write_indent(translator);
    
    if (strlen(size) > 0) {
        /* Fixed-size array: type name[N] = {init}; */
        fprintf(translator->output, "%s %s", c_type, rest);
        /* Insert size before rest */
        /* Actually, we need to reconstruct: type name[size] = init; */
        /* For now, simple approach: type name rest, and add size later */
        /* Better approach: parse name and init from rest */
    } else {
        /* Dynamic array: HustVec_type* name; */
        fprintf(translator->output, "HustVec_%s* %s", c_type, rest);
    }
    
    /* Ensure semicolon */
    if (!strchr(rest, ';')) {
        fprintf(translator->output, ";");
    }
    
    fprintf(translator->output, "\n");
}

/* Helper: Check if line is a string declaration */
static bool translator_is_string_declaration(const char* line) {
    if (!line) return false;
    
    /* Look for pattern: String name = "..." */
    if (strncmp(line, "String ", 7) == 0) {
        return true;
    }
    
    return false;
}

/* Helper: Translate string declaration */
static void translator_translate_string_decl(Translator* translator, const char* line) {
    if (!translator || !line) return;
    
    /* Parse: String name = "value"; or String name; */
    char name[64] = {0};
    char value[256] = {0};
    int i = 7, j = 0;  /* Skip "String " */
    
    /* Extract name */
    while (line[i] && line[i] != ' ' && line[i] != '\t' && line[i] != '=' && line[i] != ';' && j < 63) {
        name[j++] = line[i++];
    }
    name[j] = '\0';
    
    /* Skip whitespace and = */
    while (line[i] == ' ' || line[i] == '\t') i++;
    if (line[i] == '=') i++;
    while (line[i] == ' ' || line[i] == '\t') i++;
    
    /* Extract value (if any) */
    if (line[i] == '"') {
        i++;  /* Skip opening quote */
        j = 0;
        while (line[i] && line[i] != '"' && j < 255) {
            value[j++] = line[i++];
        }
        value[j] = '\0';
    }
    
    /* Output C declaration */
    translator_write_indent(translator);
    
    if (strlen(value) > 0) {
        /* String with initialization: HustString* name = HustString_new("value"); */
        fprintf(translator->output, "HustString* %s = HustString_new(\"%s\");\n", name, value);
    } else {
        /* String without initialization: HustString* name = NULL; */
        fprintf(translator->output, "HustString* %s = NULL;\n", name);
    }
}

/* ============================================
 * Class Translation
 * ============================================ */

/* Helper: Check if line is a class definition */
static bool translator_is_class_definition(const char* line) {
    if (!line) return false;
    return (strncmp(line, "class ", 6) == 0);
}

/* Helper: Check if line is an interface definition */
static bool translator_is_interface_definition(const char* line) {
    if (!line) return false;
    return (strncmp(line, "interface ", 10) == 0);
}

/* Helper: Check if line is an enum definition */
static bool translator_is_enum_definition(const char* line) {
    if (!line) return false;
    return (strncmp(line, "enum ", 5) == 0);
}

/* Helper: Extract class name from class definition line */
static bool translator_extract_class_name(const char* line, char* class_name, size_t name_size) {
    if (!line || !class_name || name_size == 0) return false;
    
    /* Skip "class " */
    const char* p = line + 6;
    
    /* Skip whitespace */
    while (*p == ' ' || *p == '\t') p++;
    
    /* Extract name */
    int j = 0;
    while (*p && *p != ' ' && *p != '\t' && *p != '{' && j < (int)name_size - 1) {
        class_name[j++] = *p++;
    }
    class_name[j] = '\0';
    
    return (j > 0);
}

/* Helper: Check if line is a field declaration (inside class) */
static bool translator_is_field_declaration(const char* line) {
    if (!line) return false;
    
    /* Check if line starts with a type (including array types like i32[3][3]) */
    /* Must have a space after type/array dimensions, followed by field name */
    const char* p = line;
    
    /* Skip public prefix */
    if (strncmp(p, "public ", 7) == 0) {
        p += 7;
    }
    
    /* Check for array type pattern: type[dims] fieldname */
    /* First check base type */
    if (strncmp(p, "i32", 3) == 0 ||
        strncmp(p, "i64", 3) == 0 ||
        strncmp(p, "f32", 3) == 0 ||
        strncmp(p, "f64", 3) == 0 ||
        strncmp(p, "bool", 4) == 0 ||
        strncmp(p, "char", 4) == 0 ||
        strncmp(p, "String", 6) == 0) {
        
        /* Skip type characters */
        while (*p && (isalnum(*p) || *p == '_')) p++;
        
        /* Skip array dimensions [num][num]... */
        while (*p == '[') {
            p++;
            while (*p && *p != ']') p++;
            if (*p == ']') p++;
        }
        
        /* Check if next char is space or tab (field name follows) */
        if (*p == ' ' || *p == '\t') {
            return true;
        }
    }
    
    return false;
}

/* Helper: Check if line is a method definition (inside class) */
static bool translator_is_method_definition(Translator* translator, const char* line) {
    if (!line) return false;
    
    /* Method definitions have type + name + (params) pattern */
    /* Similar to function definition but inside class */
    
    /* Check for return type */
    const char* p = line;
    
    /* Skip public prefix */
    if (strncmp(p, "public ", 7) == 0) {
        p += 7;
    }
    
    /* Skip readonly modifier */
    if (strncmp(p, "readonly ", 9) == 0) {
        p += 9;
    }
    
    /* Exclude macro calls like println!(...) */
    if (strstr(p, "!(")) {
        return false;
    }
    
    /* Check for constructor pattern: ClassName(...) */
    /* Constructor has no return type, just ClassName(params) */
    const char* paren = strchr(p, '(');
    if (paren) {
        /* Check if there's a type before the method name */
        const char* space = strchr(p, ' ');
        if (space && space < paren) {
            /* Has return type - check if it's a known type */
            if (strncmp(p, "i32 ", 4) == 0 ||
                strncmp(p, "i64 ", 4) == 0 ||
                strncmp(p, "f32 ", 4) == 0 ||
                strncmp(p, "f64 ", 4) == 0 ||
                strncmp(p, "bool ", 5) == 0 ||
                strncmp(p, "char ", 5) == 0 ||
                strncmp(p, "String ", 7) == 0 ||
                strncmp(p, "void ", 5) == 0) {
                return true;
            }
            /* Class-typed return: `Board make()`. Without this the whole
             * method was skipped, so calls linked against nothing. */
            size_t type_len = 0;
            while (p + type_len < space &&
                   (isalnum((unsigned char)p[type_len]) || p[type_len] == '_')) {
                type_len++;
            }
            if (translator && type_len > 0 &&
                translator_is_known_class(translator, p, type_len)) {
                return true;
            }
        } else {
            /* No return type - this is a constructor */
            return true;
        }
    }
    
    return false;
}

/* Helper: Translate match statement to switch */
static void translator_translate_match(Translator* translator, const char* line) {
    if (!translator || !line) return;
    
    /* Parse: match expr { */
    char expr[128] = {0};
    const char* p = line + 5;  /* Skip "match" */
    while (*p == ' ' || *p == '\t') p++;
    
    /* Extract expression until { */
    int j = 0;
    while (*p && *p != '{' && j < 127) {
        expr[j++] = *p++;
    }
    expr[j] = '\0';
    
    /* Trim trailing whitespace from expr */
    char* end = expr + strlen(expr) - 1;
    while (end > expr && (*end == ' ' || *end == '\t')) {
        *end-- = '\0';
    }
    
    /* Output switch statement */
    translator_write_indent(translator);
    fprintf(translator->output, "switch (%s) {\n", expr);
    translator->indent_level++;
}

/* Helper: Translate match case to switch case */
static void translator_translate_match_case(Translator* translator, const char* line) {
    if (!translator || !line) return;
    
    /* Parse: Pattern : statement */
    char pattern[128] = {0};
    const char* p = line;
    while (*p == ' ' || *p == '\t') p++;
    
    /* Extract pattern until : */
    int j = 0;
    while (*p && *p != ':' && j < 127) {
        pattern[j++] = *p++;
    }
    pattern[j] = '\0';
    
    /* Trim trailing whitespace from pattern */
    char* end = pattern + strlen(pattern) - 1;
    while (end > pattern && (*end == ' ' || *end == '\t')) {
        *end-- = '\0';
    }
    
    /* Convert enum pattern (Color.Red) to C enum value (Color_Red) */
    char c_pattern[128] = {0};
    const char* dot = strstr(pattern, ".");
    if (dot) {
        /* Replace . with _ */
        strncpy(c_pattern, pattern, dot - pattern);
        strcat(c_pattern, "_");
        strcat(c_pattern, dot + 1);
    } else {
        strcpy(c_pattern, pattern);
    }
    
    /* Check for default case */
    if (strcmp(c_pattern, "default") == 0) {
        translator_write_indent(translator);
        fprintf(translator->output, "default:\n");
    } else {
        translator_write_indent(translator);
        fprintf(translator->output, "case %s:\n", c_pattern);
    }
    translator->indent_level++;
}

/* Helper: Translate match case body (statement after :) */
static void translator_translate_match_case_body(Translator* translator, const char* line) {
    if (!translator || !line) return;
    
    /* Find : in line */
    const char* colon = strchr(line, ':');
    if (!colon) return;
    
    /* Skip : and whitespace */
    colon++;
    while (*colon == ' ' || *colon == '\t') colon++;
    
    /* Normalize the case body into a C statement. */
    char stmt[512] = {0};
    strncpy(stmt, colon, sizeof(stmt) - 1);
    size_t len = strlen(stmt);
    while (len > 0 && (stmt[len - 1] == ' ' || stmt[len - 1] == '\t' ||
                       stmt[len - 1] == ',' || stmt[len - 1] == '\r')) {
        stmt[--len] = '\0';
    }
    if (len > 0 && stmt[len - 1] != ';' && stmt[len - 1] != '{' && stmt[len - 1] != '}') {
        strncat(stmt, ";", sizeof(stmt) - strlen(stmt) - 1);
    }
    
    if (stmt[0] == '{') {
        translator_write_indent(translator);
        fprintf(translator->output, "%s\n", stmt);
        translator->indent_level++;
        translator->in_match_block = true;
        return;
    }
    
    translator_write_indent(translator);
    fprintf(translator->output, "%s\n", stmt);
    
    /* Add break; after case body */
    translator->indent_level--;
    translator_write_indent(translator);
    fprintf(translator->output, "break;\n");
}

/* Helper: Close match/switch block */
static void translator_translate_match_end(Translator* translator) {
    if (!translator) return;
    translator->indent_level--;
    translator_write_indent(translator);
    fprintf(translator->output, "}\n");
}

/* Helper: Check if line is a match case */
static bool translator_is_match_case(const char* line) {
    if (!line) return false;
    
    /* Match case pattern: something : something */
    const char* colon = strchr(line, ':');
    if (!colon) return false;
    
    /* Check if it looks like a case (not a regular statement with :) */
    /* Case patterns: Color.Red, default, Number, etc. */
    const char* p = line;
    while (*p == ' ' || *p == '\t') p++;
    
    /* Should not start with common statement keywords */
    if (strncmp(p, "i32 ", 4) == 0 ||
        strncmp(p, "i64 ", 4) == 0 ||
        strncmp(p, "f32 ", 4) == 0 ||
        strncmp(p, "f64 ", 4) == 0 ||
        strncmp(p, "bool ", 5) == 0 ||
        strncmp(p, "char ", 5) == 0 ||
        strncmp(p, "String ", 7) == 0 ||
        strncmp(p, "void ", 5) == 0 ||
        strncmp(p, "return ", 7) == 0) {
        return false;
    }
    
    return true;
}

/* Helper: Check if line is match statement */
static bool translator_is_match_statement(const char* line) {
    if (!line) return false;
    return (strncmp(line, "match ", 6) == 0);
}

/* Helper: Check if line is match end (closing brace) */
static bool translator_is_match_end(const char* line) {
    if (!line) return false;
    
    const char* p = line;
    while (*p == ' ' || *p == '\t') p++;
    
    return (*p == '}' && (p[1] == '\0' || p[1] == ' ' || p[1] == '\t' || p[1] == ';'));
}

/* Helper: Translate class field to C struct member */
static void translator_translate_field(Translator* translator, const char* line, FILE* struct_output) {
    if (!translator || !line || !struct_output) return;
    
    /* Parse: type name; or type name = value; */
    char type[32] = {0};
    char rest[256] = {0};
    int i = 0, j = 0;
    
    /* Skip public prefix */
    if (strncmp(line, "public ", 7) == 0) {
        i = 7;
    }
    
    /* Extract type */
    while (line[i] && line[i] != ' ' && line[i] != '\t' && j < 31) {
        type[j++] = line[i++];
    }
    type[j] = '\0';
    
    /* Skip whitespace */
    while (line[i] == ' ' || line[i] == '\t') i++;
    
    /* Rest of line */
    strncpy(rest, &line[i], sizeof(rest) - 1);
    rest[sizeof(rest) - 1] = '\0';
    
    /* Get C type */
    const char* c_type = get_c_type(type);
    
    /* Output struct member */
    fprintf(struct_output, "    %s %s", c_type, rest);
    if (!strchr(rest, ';')) {
        fprintf(struct_output, ";");
    }
    fprintf(struct_output, "\n");
}

/* Helper: Translate class method to C function */
static void translator_translate_method(Translator* translator, const char* line, const char* class_name) {
    if (!translator || !line || !class_name) return;
    
    /* Parse method signature: [public] [return_type] method_name(params) { */
    /* Constructor: [public] ClassName(params) { */
    char return_type[32] = {0};
    char method_name[64] = {0};
    char params[256] = {0};
    int i = 0, j = 0;
    
    /* Skip public prefix */
    if (strncmp(line, "public ", 7) == 0) {
        i = 7;
    }
    
    /* Check if this is a constructor: ClassName(...) with no return type */
    /* Look ahead to see if there's a space before ( */
    const char* paren = strchr(line + i, '(');
    const char* space = strchr(line + i, ' ');
    
    bool is_constructor = false;
    if (paren && (!space || space > paren)) {
        /* No space before ( - this is constructor: ClassName(...) */
        is_constructor = true;
    } else if (paren && space && space < paren) {
        /* Check if the word before ( is the class name (constructor) or a type */
        char first_word[64] = {0};
        const char* p = line + i;
        j = 0;
        while (*p && *p != ' ' && *p != '\t' && *p != '(' && j < 63) {
            first_word[j++] = *p++;
        }
        first_word[j] = '\0';
        
        /* If first word is class name, it's a constructor */
        if (strcmp(first_word, class_name) == 0) {
            is_constructor = true;
        }
    }
    
    if (is_constructor) {
        /* Constructor: no return type, method name is class name */
        strcpy(return_type, "");  /* Empty return type for constructor */
        strcpy(method_name, class_name);
        
        /* Skip to ( */
        while (line[i] && line[i] != '(') i++;
    } else {
        /* Regular method: extract return type */
        j = 0;  /* Reset j for return_type extraction */
        while (line[i] && line[i] != ' ' && line[i] != '\t' && j < 31) {
            return_type[j++] = line[i++];
        }
        return_type[j] = '\0';
        
        /* Skip whitespace */
        while (line[i] == ' ' || line[i] == '\t') i++;
        
        /* Extract method name */
        j = 0;  /* Reset j for method_name extraction */
        while (line[i] && line[i] != '(' && line[i] != ' ' && line[i] != '\t' && j < 63) {
            method_name[j++] = line[i++];
        }
        method_name[j] = '\0';
    }
    
    /* Skip ( */
    if (line[i] == '(') i++;
    
    /* Extract params */
    j = 0;
    while (line[i] && line[i] != ')' && j < 255) {
        params[j++] = line[i++];
    }
    params[j] = '\0';
    
    /* Convert return type */
    const char* c_return_type = get_c_type(return_type);
    
    /* Build C function signature */
    translator_write_indent(translator);
    
    if (is_constructor) {
        /* Constructor: ClassName* ClassName_new(params) - no self param */
        fprintf(translator->output, "%s* %s_new(", class_name, class_name);
        
        /* Add params if any */
        if (strlen(params) > 0) {
            /* Parse and convert params */
            char param_copy[256];
            strncpy(param_copy, params, sizeof(param_copy) - 1);
            param_copy[sizeof(param_copy) - 1] = '\0';
            
            /* Remove trailing ) if present */
            char* rparen = strrchr(param_copy, ')');
            if (rparen) *rparen = '\0';
            
            /* Remove trailing { if present */
            char* brace = strrchr(param_copy, '{');
            if (brace) *brace = '\0';
            
            char* token = strtok(param_copy, ",");
            bool first = true;
            while (token) {
                /* Trim whitespace */
                while (*token == ' ' || *token == '\t') token++;
                
                if (strlen(token) > 0) {
                    if (!first) {
                        fprintf(translator->output, ", ");
                    }
                    
                    /* Parse type and name */
                    char p_type[32] = {0};
                    char p_name[32] = {0};
                    int k = 0, l = 0;
                    
                    /* Extract type */
                    while (token[k] && token[k] != ' ' && token[k] != '\t' && l < 31) {
                        p_type[l++] = token[k++];
                    }
                    p_type[l] = '\0';
                    
                    /* Skip whitespace */
                    while (token[k] == ' ' || token[k] == '\t') k++;
                    
                    /* Extract name */
                    l = 0;
                    while (token[k] && token[k] != ' ' && token[k] != '\t' && token[k] != ',' && l < 31) {
                        p_name[l++] = token[k++];
                    }
                    p_name[l] = '\0';
                    
                    /* Convert type */
                    const char* c_type = get_c_type(p_type);
                    
                    /* Add param */
                    fprintf(translator->output, "%s %s", c_type, p_name);
                    first = false;
                }
                
                token = strtok(NULL, ",");
            }
        }
        
        fprintf(translator->output, ") {\n");
    } else {
        /* Regular method: return_type ClassName_methodName(ClassName* self, params) */
        fprintf(translator->output, "%s %s_%s(%s* self", c_return_type, class_name, method_name, class_name);
        
        /* Add params if any */
        if (strlen(params) > 0) {
            /* Parse and convert params */
            char param_copy[256];
            strncpy(param_copy, params, sizeof(param_copy) - 1);
            param_copy[sizeof(param_copy) - 1] = '\0';
            
            char* token = strtok(param_copy, ",");
            while (token) {
                /* Trim whitespace */
                while (*token == ' ' || *token == '\t') token++;
                
                /* Parse type and name */
                char p_type[32] = {0};
                char p_name[32] = {0};
                int k = 0, l = 0;
                
                /* Extract type */
                while (token[k] && token[k] != ' ' && token[k] != '\t' && l < 31) {
                    p_type[l++] = token[k++];
                }
                p_type[l] = '\0';
                
                /* Skip whitespace */
                while (token[k] == ' ' || token[k] == '\t') k++;
                
                /* Extract name */
                l = 0;
                while (token[k] && token[k] != ' ' && token[k] != '\t' && token[k] != ',' && l < 31) {
                    p_name[l++] = token[k++];
                }
                p_name[l] = '\0';
                
                /* Convert type */
                const char* c_type = get_c_type(p_type);
                
                /* Add param */
                fprintf(translator->output, ", %s %s", c_type, p_name);
                
                token = strtok(NULL, ",");
            }
        }
        
        fprintf(translator->output, ") {\n");
    }
    
    translator->indent_level++;
    
    /* Close the method body with } */
    translator->indent_level--;
    translator_write_indent(translator);
    fprintf(translator->output, "}\n\n");
}

/* Helper: Check if class has extends clause */
static bool translator_class_has_extends(const char* line, char* parent_class, size_t parent_size) {
    if (!line || !parent_class || parent_size == 0) return false;
    
    /* Look for "extends" keyword */
    const char* extends_pos = strstr(line, "extends");
    if (!extends_pos) return false;
    
    /* Skip "extends" and whitespace */
    extends_pos += 7;
    while (*extends_pos == ' ' || *extends_pos == '\t') extends_pos++;
    
    /* Extract parent class name */
    int j = 0;
    while (*extends_pos && *extends_pos != ' ' && *extends_pos != '\t' && *extends_pos != '{' && j < (int)parent_size - 1) {
        parent_class[j++] = *extends_pos++;
    }
    parent_class[j] = '\0';
    
    return (j > 0);
}

/* Helper: Extract class name and parent class from class definition */
static bool translator_extract_class_info(const char* line, char* class_name, size_t class_size, char* parent_class, size_t parent_size) {
    if (!line || !class_name || !parent_class || class_size == 0 || parent_size == 0) return false;
    
    /* Skip "class " */
    const char* p = line + 6;
    while (*p == ' ' || *p == '\t') p++;
    
    /* Extract class name */
    int j = 0;
    while (*p && *p != ' ' && *p != '\t' && *p != '{' && j < (int)class_size - 1) {
        class_name[j++] = *p++;
    }
    class_name[j] = '\0';
    
    /* Check for extends */
    parent_class[0] = '\0';
    translator_class_has_extends(line, parent_class, parent_size);
    
    return (j > 0);
}

/* Check if class implements interface */
static bool translator_class_implements_interface(const char* line, char* interface_name, size_t interface_size) {
    if (!line || !interface_name || interface_size == 0) return false;
    
    const char* impl = strstr(line, "implements");
    if (!impl) return false;
    
    impl += 10;  /* Skip "implements" */
    while (*impl == ' ' || *impl == '\t') impl++;
    
    int j = 0;
    while (*impl && *impl != ' ' && *impl != '\t' && *impl != '{' && j < (int)interface_size - 1) {
        interface_name[j++] = *impl++;
    }
    interface_name[j] = '\0';
    
    return (j > 0);
}

/* Extract class name, parent class, and interface from class definition */
static bool translator_extract_class_full_info(const char* line, 
    char* class_name, size_t class_size,
    char* parent_class, size_t parent_size,
    char* interface_name, size_t interface_size) {
    if (!line || !class_name || !parent_class || !interface_name || 
        class_size == 0 || parent_size == 0 || interface_size == 0) return false;
    
    /* Skip "class " */
    const char* p = line + 6;
    while (*p == ' ' || *p == '\t') p++;
    
    /* Extract class name */
    int j = 0;
    while (*p && *p != ' ' && *p != '\t' && *p != '{' && j < (int)class_size - 1) {
        class_name[j++] = *p++;
    }
    class_name[j] = '\0';
    
    /* Check for extends */
    parent_class[0] = '\0';
    translator_class_has_extends(line, parent_class, parent_size);
    
    /* Check for implements */
    interface_name[0] = '\0';
    translator_class_implements_interface(line, interface_name, interface_size);
    
    return (j > 0);
}

/* Translate class definition with inheritance support */
/* Find the matching closing brace for an opening brace (string-aware). */
static const char* translator_match_brace(const char* open) {
    if (!open || *open != '{') return NULL;
    int depth = 1;
    bool in_string = false;
    bool escaped = false;
    const char* p = open + 1;
    while (*p) {
        if (in_string) {
            if (escaped) escaped = false;
            else if (*p == '\\') escaped = true;
            else if (*p == '"') in_string = false;
            p++;
            continue;
        }
        if (*p == '"') { in_string = true; p++; continue; }
        if (*p == '{') depth++;
        else if (*p == '}') {
            depth--;
            if (depth == 0) return p;
        }
        p++;
    }
    return NULL;
}

/* Rewrite type tokens outside strings. */
static void translator_rewrite_type_tokens(const char* line, char* out, size_t out_size) {
    if (!line || !out || out_size == 0) return;
    size_t o = 0;
    const char* p = line;
    while (*p && o + 1 < out_size) {
        if (*p == '"') {
            out[o++] = *p++;
            while (*p && o + 1 < out_size) {
                if (*p == '\\' && p[1]) {
                    out[o++] = *p++;
                    if (o + 1 < out_size) out[o++] = *p++;
                } else if (*p == '"') {
                    out[o++] = *p++;
                    break;
                } else {
                    out[o++] = *p++;
                }
            }
            continue;
        }
        if (isalpha((unsigned char)*p) || *p == '_') {
            char token[64] = {0};
            size_t n = 0;
            while ((isalnum((unsigned char)*p) || *p == '_') && n < sizeof(token) - 1) {
                token[n++] = *p++;
            }
            token[n] = '\0';
            const char* ct = get_c_type(token);
            if (ct && strcmp(ct, token) != 0) {
                o += (size_t)snprintf(out + o, out_size - o, "%s", ct);
            } else {
                o += (size_t)snprintf(out + o, out_size - o, "%s", token);
            }
            continue;
        }
        out[o++] = *p++;
    }
    out[o] = '\0';
}

/* Resolve obj.field for a class method body (self) or a known object variable. */
static const ClassFieldInfo* translator_resolve_object_field(Translator* translator,
                                                             const char* class_name,
                                                             const char* obj, size_t obj_len,
                                                             const char* field) {
    if (class_name && *class_name && obj_len == 4 && strncmp(obj, "self", 4) == 0) {
        return translator_find_class_field(translator, class_name, field);
    }
    if (!translator || !obj || !field) return NULL;
    const char* cls = translator_find_object_class(translator, obj, obj_len);
    if (!cls) return NULL;
    return translator_find_class_field(translator, cls, field);
}

/* Lower this.field / obj.field operations to HustVec calls for dynamic-array
 * fields: .push(...), .pop(), .len() and [i] indexing. */
static bool translator_rewrite_class_field_ops(Translator* translator,
                                               const char* class_name,
                                               const char* text, char* out, size_t out_size) {
    if (!translator || !text || !out || out_size == 0) return false;
    size_t o = 0;
    bool changed = false;
    const char* p = text;
    while (*p && o + 1 < out_size) {
        if (*p == '"') {
            out[o++] = *p++;
            while (*p && o + 1 < out_size) {
                if (*p == '\\' && p[1]) {
                    out[o++] = *p++;
                    if (o + 1 < out_size) out[o++] = *p++;
                } else if (*p == '"') {
                    out[o++] = *p++;
                    break;
                } else {
                    out[o++] = *p++;
                }
            }
            continue;
        }
        if (*p == '/' && p[1] == '/') {
            while (*p && o + 1 < out_size) out[o++] = *p++;
            break;
        }
        if (isalpha((unsigned char)*p) || *p == '_') {
            char name[64] = {0};
            size_t n = 0;
            while ((isalnum((unsigned char)*p) || *p == '_') && n < sizeof(name) - 1) {
                name[n++] = *p++;
            }
            name[n] = '\0';

            const char* q = p;
            while (*q == ' ' || *q == '\t') q++;
            const char* sep = NULL;
            const char* field_start = NULL;
            if (q[0] == '-' && q[1] == '>') {
                sep = "->";
                field_start = q + 2;
            } else if (q[0] == '.') {
                sep = ".";
                field_start = q + 1;
            }
            if (sep && (isalpha((unsigned char)*field_start) || *field_start == '_')) {
                char field_name[64] = {0};
                size_t fn = 0;
                const char* fp = field_start;
                while ((isalnum((unsigned char)*fp) || *fp == '_') && fn < sizeof(field_name) - 1) {
                    field_name[fn++] = *fp++;
                }
                field_name[fn] = '\0';
                const ClassFieldInfo* fi = translator_resolve_object_field(
                    translator, class_name, name, n, field_name);
                if (fi && fi->is_dynamic) {
                    char expr[192] = {0};
                    snprintf(expr, sizeof(expr), "%.*s%s%s", (int)n, name, sep, field_name);
                    const char* r = fp;
                    char vec_type[128] = {0};
                    translator_make_vec_type(fi->base_type, fi->dim_count,
                                             vec_type, sizeof(vec_type));
                    if (strncmp(r, ".len", 4) == 0) {
                        const char* s2 = r + 4;
                        while (*s2 == ' ' || *s2 == '\t') s2++;
                        if (s2[0] == '(' && s2[1] == ')') {
                            o += (size_t)snprintf(out + o, out_size - o,
                                                  "%s_len(&%s)", vec_type, expr);
                            p = s2 + 2;
                            changed = true;
                            continue;
                        }
                    }
                    if (strncmp(r, ".push(", 6) == 0) {
                        o += (size_t)snprintf(out + o, out_size - o,
                                              "%s_push(&%s, ", vec_type, expr);
                        p = r + 6;
                        if (strcmp(fi->base_type, "String") == 0 && fi->dim_count == 1) {
                            const char* a = p;
                            while (*a == ' ' || *a == '\t') a++;
                            if (*a == '"') {
                                while (p < a && o + 1 < out_size) out[o++] = *p++;
                                const char* es = a + 1;
                                while (*es && *es != '"') {
                                    if (*es == '\\' && es[1]) es += 2;
                                    else es++;
                                }
                                if (*es == '"') {
                                    o += (size_t)snprintf(out + o, out_size - o,
                                                          "HustString_new(%.*s)",
                                                          (int)(es - a + 1), a);
                                    p = es + 1;
                                }
                            }
                        }
                        changed = true;
                        continue;
                    }
                    if (strncmp(r, ".pop()", 6) == 0) {
                        o += (size_t)snprintf(out + o, out_size - o,
                                              "%s_pop(&%s)", vec_type, expr);
                        p = r + 6;
                        changed = true;
                        continue;
                    }
                    if (*r == '[') {
                        o += (size_t)snprintf(out + o, out_size - o, "%s", expr);
                        const char* b = r;
                        int level = 0;
                        while (*b == '[' && level < fi->dim_count && o + 1 < out_size) {
                            const char* close = strchr(b + 1, ']');
                            if (!close) break;
                            o += (size_t)snprintf(out + o, out_size - o,
                                                  ".data[%.*s]", (int)(close - (b + 1)), b + 1);
                            b = close + 1;
                            level++;
                        }
                        p = b;
                        changed = true;
                        continue;
                    }
                }
            }

            o += (size_t)snprintf(out + o, out_size - o, "%s", name);
            continue;
        }
        out[o++] = *p++;
    }
    out[o] = '\0';
    return changed;
}

/* 0 = not a String expression, 1 = String value expression, 2 = string literal. */
static int translator_string_expr_kind(Translator* translator, const char* class_name,
                                       const char* text, size_t len) {
    char buf[256] = {0};
    while (len > 0 && (*text == ' ' || *text == '\t')) { text++; len--; }
    while (len > 0 && (text[len - 1] == ' ' || text[len - 1] == '\t')) len--;
    if (len == 0 || len >= sizeof(buf)) return 0;
    memcpy(buf, text, len);
    buf[len] = '\0';
    if (buf[0] == '"') {
        return (len >= 2 && buf[len - 1] == '"') ? 2 : 0;
    }

    const char* p = buf;
    char base[64] = {0};
    size_t bn = 0;
    while ((isalnum((unsigned char)*p) || *p == '_') && bn < sizeof(base) - 1) {
        base[bn++] = *p++;
    }
    base[bn] = '\0';
    if (bn == 0) return 0;
    const char* q = p;
    if (q[0] == '-' && q[1] == '>') q += 2;
    else if (*q == '.') q += 1;
    else {
        return translator_is_string_var(translator, base, bn) ? 1 : 0;
    }
    if (!(isalpha((unsigned char)*q) || *q == '_')) {
        return translator_is_string_var(translator, base, bn) ? 1 : 0;
    }

    char field[64] = {0};
    size_t fn = 0;
    const char* fp = q;
    while ((isalnum((unsigned char)*fp) || *fp == '_') && fn < sizeof(field) - 1) {
        field[fn++] = *fp++;
    }
    field[fn] = '\0';
    const ClassFieldInfo* fi = translator_resolve_object_field(translator, class_name,
                                                               base, bn, field);
    if (!fi || strcmp(fi->base_type, "String") != 0) return 0;
    if (fi->dim_count == 0) return (*fp == '\0') ? 1 : 0;
    if (fi->is_dynamic) return (strncmp(fp, ".data[", 6) == 0) ? 1 : 0;
    return (*fp == '[') ? 1 : 0;
}

static const char* translator_operand_start_back(const char* text, const char* end) {
    const char* s = end;
    while (s > text && (s[-1] == ' ' || s[-1] == '\t')) s--;
    if (s > text && s[-1] == '"') {
        const char* q = s - 2;
        while (q >= text) {
            if (*q == '"' && !(q > text && q[-1] == '\\')) return q;
            q--;
        }
        return text;
    }
    while (s > text && (isalnum((unsigned char)s[-1]) || s[-1] == '_' ||
                        s[-1] == '.' || s[-1] == '>' || s[-1] == '-' ||
                        s[-1] == '[' || s[-1] == ']')) s--;
    return s;
}

static const char* translator_operand_end_forward(const char* start) {
    if (*start == '"') {
        const char* p = start + 1;
        while (*p) {
            if (*p == '\\' && p[1]) p += 2;
            else if (*p == '"') return p + 1;
            else p++;
        }
        return p;
    }
    const char* p = start;
    while (*p && (isalnum((unsigned char)*p) || *p == '_' || *p == '.' ||
                  *p == '>' || *p == '-' || *p == '[' || *p == ']')) p++;
    return p;
}

/* String equality for class String fields/elements and registered String vars. */
static bool translator_rewrite_class_string_comparisons(Translator* translator,
                                                         const char* class_name,
                                                         const char* text,
                                                         char* out, size_t out_size) {
    if (!translator || !text || !out || out_size == 0) return false;
    size_t o = 0;
    bool changed = false;
    const char* seg = text;
    const char* p = text;
    while (*p) {
        if (*p == '"') {
            p++;
            while (*p) {
                if (*p == '\\' && p[1]) p += 2;
                else if (*p == '"') { p++; break; }
                else p++;
            }
            continue;
        }
        bool is_eq = (p[0] == '=' && p[1] == '=');
        bool is_ne = (p[0] == '!' && p[1] == '=');
        if (is_eq && p > text && (p[-1] == '<' || p[-1] == '>' ||
                                  p[-1] == '!' || p[-1] == '=')) is_eq = false;
        if (!is_eq && !is_ne) { p++; continue; }

        const char* op = p;
        const char* op_end = p + 2;
        const char* left_end = op;
        const char* left_start = translator_operand_start_back(text, left_end);
        const char* right_start = op_end;
        while (*right_start == ' ' || *right_start == '\t') right_start++;
        const char* right_end = translator_operand_end_forward(right_start);
        if (left_start < seg || right_end <= right_start) { p = op_end; continue; }
        size_t llen = (size_t)(left_end - left_start);
        size_t rlen = (size_t)(right_end - right_start);

        int lk = translator_string_expr_kind(translator, class_name, left_start, llen);
        int rk = translator_string_expr_kind(translator, class_name, right_start, rlen);
        if ((lk != 1 && lk != 2) || (rk != 1 && rk != 2) || (lk == 2 && rk == 2)) {
            p = op_end;
            continue;
        }

        while (seg < left_start && o + 1 < out_size) out[o++] = *seg++;
        if (lk == 1 && rk == 2) {
            o += (size_t)snprintf(out + o, out_size - o,
                                  "%sHustString_equals_cstr(%.*s, %.*s)",
                                  is_ne ? "!" : "", (int)llen, left_start, (int)rlen, right_start);
        } else if (lk == 2 && rk == 1) {
            o += (size_t)snprintf(out + o, out_size - o,
                                  "%sHustString_equals_cstr(%.*s, %.*s)",
                                  is_ne ? "!" : "", (int)rlen, right_start, (int)llen, left_start);
        } else {
            o += (size_t)snprintf(out + o, out_size - o,
                                  "%sHustString_equals(%.*s, %.*s)",
                                  is_ne ? "!" : "", (int)llen, left_start, (int)rlen, right_start);
        }
        seg = right_end;
        p = right_end;
        changed = true;
    }
    if (changed) {
        while (*seg && o + 1 < out_size) out[o++] = *seg++;
        out[o] = '\0';
        return true;
    }
    out[o] = '\0';
    return false;
}

/* Wrap a string literal assigned to a String field/variable: s = "x" -> HustString_new("x"). */
static bool translator_rewrite_class_string_assign(Translator* translator,
                                                   const char* class_name,
                                                   const char* text,
                                                   char* out, size_t out_size) {
    if (!translator || !text || !out || out_size == 0) return false;
    size_t o = 0;
    bool changed = false;
    const char* seg = text;
    const char* p = text;
    while (*p) {
        if (*p == '"') {
            p++;
            while (*p) {
                if (*p == '\\' && p[1]) p += 2;
                else if (*p == '"') { p++; break; }
                else p++;
            }
            continue;
        }
        if (*p != '=' || p[1] == '=' ||
            (p > text && (p[-1] == '=' || p[-1] == '!' || p[-1] == '<' || p[-1] == '>'))) {
            p++;
            continue;
        }
        const char* left_start = translator_operand_start_back(text, p);
        const char* right_start = p + 1;
        while (*right_start == ' ' || *right_start == '\t') right_start++;
        if (*right_start != '"') { p++; continue; }
        const char* right_end = translator_operand_end_forward(right_start);
        size_t llen = (size_t)(p - left_start);
        int lk = translator_string_expr_kind(translator, class_name, left_start, llen);
        if (lk != 1 || left_start < seg) { p++; continue; }
        while (seg < right_start && o + 1 < out_size) out[o++] = *seg++;
        o += (size_t)snprintf(out + o, out_size - o, "HustString_new(%.*s)",
                              (int)(right_end - right_start), right_start);
        seg = right_end;
        p = right_end;
        changed = true;
    }
    if (changed) {
        while (*seg && o + 1 < out_size) out[o++] = *seg++;
        out[o] = '\0';
        return true;
    }
    out[o] = '\0';
    return false;
}

/* Expressions that already carry their own ownership and must not be cloned. */
static bool translator_expr_is_no_clone(const char* expr, const char* cls) {
    if (!expr) return true;
    while (*expr == ' ' || *expr == '\t') expr++;
    if (strncmp(expr, "new ", 4) == 0) return true;
    if (strncmp(expr, "null", 4) == 0 &&
        (expr[4] == '\0' || expr[4] == ';' || isspace((unsigned char)expr[4]))) return true;
    if (strncmp(expr, "HUST_MOVE_VALUE(", 16) == 0) return true;
    if (cls && *cls) {
        char pfx[128] = {0};
        snprintf(pfx, sizeof(pfx), "%s_clone(", cls);
        if (strncmp(expr, pfx, strlen(pfx)) == 0) return true;
        snprintf(pfx, sizeof(pfx), "%s_new(", cls);
        if (strncmp(expr, pfx, strlen(pfx)) == 0) return true;
    }
    return false;
}

/* `b = a;` for a class with deep fields becomes `b = Type_clone(a);`. */
static bool translator_try_translate_deep_class_assign(Translator* translator, const char* line) {
    if (!translator || !line) return false;
    const char* p = line;
    while (*p == ' ' || *p == '\t') p++;
    char lhs[64] = {0};
    size_t n = 0;
    while ((isalnum((unsigned char)*p) || *p == '_') && n < sizeof(lhs) - 1) lhs[n++] = *p++;
    lhs[n] = '\0';
    if (!lhs[0]) return false;
    while (*p == ' ' || *p == '\t') p++;
    if (*p != '=' || p[1] == '=') return false;
    const char* cls = translator_find_object_class(translator, lhs, n);
    if (!cls || !translator_class_has_deep_fields(translator, cls)) return false;
    p++;
    while (*p == ' ' || *p == '\t') p++;
    char val[256] = {0};
    strncpy(val, p, sizeof(val) - 1);
    size_t vlen = strlen(val);
    while (vlen > 0 && (val[vlen - 1] == ';' || val[vlen - 1] == ' ' || val[vlen - 1] == '\t')) {
        val[--vlen] = '\0';
    }
    if (vlen == 0) return false;
    if (translator_expr_is_no_clone(val, cls)) return false;
    translator_write_indent(translator);
    fprintf(translator->output, "%s = %s_clone(%s);\n", lhs, cls, val);
    return true;
}

/* Rewrite this.field / this.method(...) inside a class body line. */
static void translator_rewrite_this_line(const char* line, bool is_ctor,
                                         const char* class_name,
                                         char* out, size_t out_size) {
    if (!line || !out || out_size == 0) return;
    size_t o = 0;
    const char* p = line;
    while (*p && o + 1 < out_size) {
        if (*p == '"') {
            out[o++] = *p++;
            while (*p && o + 1 < out_size) {
                if (*p == '\\' && p[1]) {
                    out[o++] = *p++;
                    if (o + 1 < out_size) out[o++] = *p++;
                } else if (*p == '"') {
                    out[o++] = *p++;
                    break;
                } else {
                    out[o++] = *p++;
                }
            }
            continue;
        }
        
        if (strncmp(p, "this.", 5) == 0 &&
            (p == line || !(isalnum((unsigned char)p[-1]) || p[-1] == '_'))) {
            p += 5;
            char member[64] = {0};
            size_t n = 0;
            while ((isalnum((unsigned char)*p) || *p == '_') && n < sizeof(member) - 1) {
                member[n++] = *p++;
            }
            member[n] = '\0';
            
            const char* q = p;
            while (*q == ' ' || *q == '\t') q++;
            if (*q == '(') {
                const char* close = q + 1;
                int depth = 1;
                while (*close && depth > 0) {
                    if (*close == '(') depth++;
                    else if (*close == ')') depth--;
                    close++;
                }
                size_t args_len = (size_t)((close - 1) - (q + 1));
                /* A constructor's `self` is a value; a method's `self` is
                 * already a pointer. Taking &self in a normal method passed
                 * Class** and read the wrong object at run time. */
                const char* self_arg = is_ctor ? "&self" : "self";
                if (args_len > 0) {
                    o += (size_t)snprintf(out + o, out_size - o, "%s_%s(%s, %.*s)",
                                          class_name, member, self_arg, (int)args_len, q + 1);
                } else {
                    o += (size_t)snprintf(out + o, out_size - o, "%s_%s(%s)",
                                          class_name, member, self_arg);
                }
                p = close;
            } else {
                o += (size_t)snprintf(out + o, out_size - o, "%s%s%s",
                                      is_ctor ? "self." : "self->", member, "");
            }
            continue;
        }
        
        out[o++] = *p++;
    }
    out[o] = '\0';
    
    char typed[2048] = {0};
    translator_rewrite_type_tokens(out, typed, sizeof(typed));
    strncpy(out, typed, out_size - 1);
    out[out_size - 1] = '\0';
}

/* String local declaration inside a class method body. */
static bool translator_try_emit_class_string_decl(Translator* translator, const char* line,
                                                  bool is_ctor, const char* class_name) {
    const char* p = line;
    while (*p == ' ' || *p == '\t') p++;
    if (strncmp(p, "String ", 7) != 0) return false;
    p += 7;
    while (*p == ' ' || *p == '\t') p++;
    if (*p == '[') return false;
    char name[64] = {0};
    size_t n = 0;
    while ((isalnum((unsigned char)*p) || *p == '_') && n < sizeof(name) - 1) name[n++] = *p++;
    name[n] = '\0';
    if (!name[0]) return false;
    while (*p == ' ' || *p == '\t') p++;
    translator_register_string(translator, name);
    if (*p == '\0' || *p == ';') {
        translator_write_indent(translator);
        fprintf(translator->output, "HustString* %s = NULL;\n", name);
        return true;
    }
    if (*p != '=') return false;
    p++;
    while (*p == ' ' || *p == '\t') p++;
    char val[1024] = {0};
    strncpy(val, p, sizeof(val) - 1);
    size_t vlen = strlen(val);
    while (vlen > 0 && (val[vlen - 1] == ';' || val[vlen - 1] == ' ' || val[vlen - 1] == '\t')) {
        val[--vlen] = '\0';
    }
    char rew[1024] = {0};
    translator_rewrite_this_line(val, is_ctor, class_name, rew, sizeof(rew));
    char tmp[1024] = {0};
    if (translator_rewrite_object_method_calls(translator, rew, tmp, sizeof(tmp))) {
        strncpy(rew, tmp, sizeof(rew) - 1);
    }
    if (translator_rewrite_class_field_ops(translator, class_name, rew, tmp, sizeof(tmp))) {
        strncpy(rew, tmp, sizeof(rew) - 1);
    }
    if (translator_rewrite_class_string_comparisons(translator, class_name, rew, tmp, sizeof(tmp))) {
        strncpy(rew, tmp, sizeof(rew) - 1);
    }
    translator_write_indent(translator);
    if (rew[0] == '"') {
        fprintf(translator->output, "HustString* %s = HustString_new(%s);\n", name, rew);
    } else {
        fprintf(translator->output, "HustString* %s = %s;\n", name, rew);
    }
    return true;
}

/* A class-typed parameter is a C struct value; clone it at entry so the
 * callee owns its dynamic-array fields and cannot alias the caller's. */
static void translator_emit_class_param_clones(Translator* translator, const char* params) {
    if (!translator || !params || !*params) return;
    const char* p = params;
    while (*p) {
        const char* comma = strchr(p, ',');
        size_t len = comma ? (size_t)(comma - p) : strlen(p);
        char token[160] = {0};
        if (len >= sizeof(token)) len = sizeof(token) - 1;
        memcpy(token, p, len);
        token[len] = '\0';
        char* s = token;
        while (*s == ' ' || *s == '\t') s++;
        char* typ = s;
        while (*typ && *typ != ' ' && *typ != '\t' && *typ != '[') typ++;
        size_t type_len = (size_t)(typ - s);
        bool is_array_param = (*typ == '[');
        if (type_len > 0 && type_len < 64) {
            char tbuf[64] = {0};
            memcpy(tbuf, s, type_len);
            tbuf[type_len] = '\0';
            while (*typ == ' ' || *typ == '\t') typ++;
            char* name = typ;
            while (*name && *name != ' ' && *name != '\t' && *name != ',') name++;
            *name = '\0';
            if (!is_array_param && typ[0] &&
                translator_is_known_class(translator, tbuf, type_len) &&
                translator_class_has_deep_fields(translator, tbuf)) {
                translator_write_indent(translator);
                fprintf(translator->output, "%s = %s_clone(%s);\n", typ, tbuf, typ);
            }
        }
        if (!comma) break;
        p = comma + 1;
    }
}

/* Zero-initialised HustVec is a valid empty vector, but initialise explicitly
 * so class fields match local dynamic arrays. */
static void translator_emit_class_field_inits(Translator* translator, const char* class_name) {
    if (!translator || !class_name) return;
    ClassInfo* cls = translator_find_class_info(translator, class_name, strlen(class_name));
    if (!cls) return;
    for (int i = 0; i < cls->field_count; i++) {
        ClassFieldInfo* f = &cls->fields[i];
        if (!f->is_dynamic) continue;
        char vec_type[128] = {0};
        translator_make_vec_type(f->base_type, f->dim_count, vec_type, sizeof(vec_type));
        translator_write_indent(translator);
        fprintf(translator->output, "self.%s = %s_new();\n", f->name, vec_type);
    }
}

/* Deep copy helper for classes with dynamic-array fields (B5). */
static void translator_emit_class_clone(Translator* translator, const char* class_name) {
    if (!translator || !class_name) return;
    if (!translator_class_has_deep_fields(translator, class_name)) return;
    ClassInfo* cls = translator_find_class_info(translator, class_name, strlen(class_name));
    if (!cls) return;
    fprintf(translator->output, "static inline %s %s_clone(%s src) {\n",
            class_name, class_name, class_name);
    translator->indent_level++;
    translator_write_indent(translator);
    fprintf(translator->output, "%s dst = src;\n", class_name);
    if (cls->parent[0] && translator_class_has_deep_fields(translator, cls->parent)) {
        translator_write_indent(translator);
        fprintf(translator->output, "dst.%s = %s_clone(src.%s);\n",
                cls->parent, cls->parent, cls->parent);
    }
    for (int i = 0; i < cls->field_count; i++) {
        ClassFieldInfo* f = &cls->fields[i];
        if (!f->is_dynamic) continue;
        char vec_type[128] = {0};
        translator_make_vec_type(f->base_type, f->dim_count, vec_type, sizeof(vec_type));
        translator_write_indent(translator);
        fprintf(translator->output, "dst.%s = %s_clone(&src.%s);\n",
                f->name, vec_type, f->name);
    }
    translator_write_indent(translator);
    fprintf(translator->output, "return dst;\n");
    translator->indent_level--;
    fprintf(translator->output, "}\n\n");
}

/* Emit class method/constructor body lines with indentation. */
static void translator_emit_class_body(Translator* translator, const char* body,
                                       bool is_ctor, const char* class_name,
                                       const char* parent_class, const char* return_type) {
    if (!translator || !body) return;
    bool return_deep = return_type && *return_type &&
        translator_is_known_class(translator, return_type, strlen(return_type)) &&
        translator_class_has_deep_fields(translator, return_type);
    bool return_string = return_type && strcmp(return_type, "String") == 0;
    char* copy = strdup(body);
    if (!copy) return;
    
    char* saveptr = NULL;
    char* line = strtok_r(copy, "\n", &saveptr);
    while (line) {
        char* s = line;
        while (*s == ' ' || *s == '\t') s++;
        char* e = s + strlen(s);
        while (e > s && (e[-1] == ' ' || e[-1] == '\t' || e[-1] == '\r')) *--e = '\0';
        
        if (*s == '\0') {
            line = strtok_r(NULL, "\n", &saveptr);
            continue;
        }
        
        if (is_ctor && parent_class && *parent_class && strncmp(s, "super", 5) == 0) {
            const char* q = s + 5;
            while (*q == ' ' || *q == '\t') q++;
            char args[256] = {0};
            if (*q == '(') {
                const char* close = strrchr(q, ')');
                if (close) {
                    size_t alen = (size_t)(close - (q + 1));
                    if (alen >= sizeof(args)) alen = sizeof(args) - 1;
                    memcpy(args, q + 1, alen);
                    args[alen] = '\0';
                }
            }
            translator_write_indent(translator);
            fprintf(translator->output, "self.%s = %s_new(%s);\n",
                    parent_class, parent_class, args);
            line = strtok_r(NULL, "\n", &saveptr);
            continue;
        }
        
        if (*s == '}') {
            translator->indent_level--;
            if (translator->indent_level < 0) translator->indent_level = 0;
            translator_write_indent(translator);
            if (strstr(s, "else")) {
                fprintf(translator->output, "} else {\n");
                translator->indent_level++;
            } else {
                fprintf(translator->output, "}\n");
            }
            line = strtok_r(NULL, "\n", &saveptr);
            continue;
        }
        
        if (translator_try_emit_class_string_decl(translator, s, is_ctor, class_name)) {
            line = strtok_r(NULL, "\n", &saveptr);
            continue;
        }

        /* Class-typed local declaration inside a method body:
         * `Board b = new Board();` must become `Board b = Board_new();`.
         * The top-level path already does this; method bodies did not, so a
         * method returning a class emitted an untranslated `new`. */
        char decl_pre[2048] = {0};
        const char* decl_src = s;
        if (translator_rewrite_object_method_calls(translator, s, decl_pre, sizeof(decl_pre))) {
            decl_src = decl_pre;
        }
        if (translator_try_translate_class_decl(translator, decl_src)) {
            line = strtok_r(NULL, "\n", &saveptr);
            continue;
        }
        
        char rewritten[2048] = {0};
        translator_rewrite_this_line(s, is_ctor, class_name, rewritten, sizeof(rewritten));
        
        char tmp[2048] = {0};
        if (translator_rewrite_object_method_calls(translator, rewritten, tmp, sizeof(tmp))) {
            strncpy(rewritten, tmp, sizeof(rewritten) - 1);
            rewritten[sizeof(rewritten) - 1] = '\0';
        }
        if (translator_rewrite_class_field_ops(translator, class_name, rewritten, tmp, sizeof(tmp))) {
            strncpy(rewritten, tmp, sizeof(rewritten) - 1);
            rewritten[sizeof(rewritten) - 1] = '\0';
        }
        if (translator_rewrite_string_comparisons(translator, rewritten, tmp, sizeof(tmp))) {
            strncpy(rewritten, tmp, sizeof(rewritten) - 1);
            rewritten[sizeof(rewritten) - 1] = '\0';
        }
        if (translator_rewrite_class_string_comparisons(translator, class_name, rewritten, tmp, sizeof(tmp))) {
            strncpy(rewritten, tmp, sizeof(rewritten) - 1);
            rewritten[sizeof(rewritten) - 1] = '\0';
        }
        if (translator_rewrite_class_string_assign(translator, class_name, rewritten, tmp, sizeof(tmp))) {
            strncpy(rewritten, tmp, sizeof(rewritten) - 1);
            rewritten[sizeof(rewritten) - 1] = '\0';
        }

        if (strncmp(rewritten, "return", 6) == 0 &&
            (rewritten[6] == '\0' || rewritten[6] == ' ' || rewritten[6] == '\t')) {
            const char* rexpr = rewritten + 6;
            while (*rexpr == ' ' || *rexpr == '\t') rexpr++;
            char val[1024] = {0};
            strncpy(val, rexpr, sizeof(val) - 1);
            size_t vlen = strlen(val);
            while (vlen > 0 && (val[vlen - 1] == ';' || val[vlen - 1] == ' ' ||
                                val[vlen - 1] == '\t')) {
                val[--vlen] = '\0';
            }
            if (return_deep && vlen > 0 && !translator_expr_is_no_clone(val, return_type)) {
                snprintf(rewritten, sizeof(rewritten), "return %s_clone(%s);", return_type, val);
            } else if (return_string && val[0] == '"') {
                snprintf(rewritten, sizeof(rewritten), "return HustString_new(%s);", val);
            }
        }

        translator_write_indent(translator);
        fprintf(translator->output, "%s\n", rewritten);
        if (strlen(rewritten) > 0 && rewritten[strlen(rewritten) - 1] == '{') {
            translator->indent_level++;
        }
        
        line = strtok_r(NULL, "\n", &saveptr);
    }
    
    free(copy);
}

/* Emit a method or constructor with its body. */
static void translator_emit_class_method(Translator* translator, const char* sig,
                                         const char* body, const char* class_name,
                                         bool is_ctor, const char* parent_class,
                                         const char* interface_name) {
    if (!translator || !sig || !class_name) return;
    
    char line[256] = {0};
    strncpy(line, sig, sizeof(line) - 1);
    char* s = line;
    while (*s == ' ' || *s == '\t') s++;
    if (strncmp(s, "public ", 7) == 0) s += 7;
    if (strncmp(s, "readonly ", 9) == 0) s += 9;
    while (*s == ' ' || *s == '\t') s++;
    
    char* brace = strrchr(s, '{');
    if (brace) *brace = '\0';
    char* end = s + strlen(s);
    while (end > s && (end[-1] == ' ' || end[-1] == '\t')) *--end = '\0';
    
    const char* paren = strchr(s, '(');
    if (!paren) return;
    const char* close = strrchr(paren, ')');
    if (!close) return;
    
    char params[256] = {0};
    size_t plen = (size_t)(close - (paren + 1));
    if (plen >= sizeof(params)) plen = sizeof(params) - 1;
    memcpy(params, paren + 1, plen);
    params[plen] = '\0';
    
    char c_params[256] = {0};
    translator_convert_params(translator, params, c_params, sizeof(c_params));
    translator_register_string_params(translator, params);
    translator_register_array_params(translator, params);
    translator_register_class_params(translator, params);
    bool has_params = strlen(params) > 0;
    
    if (is_ctor) {
        translator_write_indent(translator);
        if (has_params) {
            fprintf(translator->output, "%s %s_new(%s) {\n", class_name, class_name, c_params);
        } else {
            fprintf(translator->output, "%s %s_new(void) {\n", class_name, class_name);
        }
        translator->indent_level++;
        translator_write_indent(translator);
        fprintf(translator->output, "%s self = {0};\n", class_name);
        if (interface_name && *interface_name) {
            translator_write_indent(translator);
            fprintf(translator->output, "self.vtable = &%s_%s_vtable;\n",
                    class_name, interface_name);
        }
        translator_emit_class_field_inits(translator, class_name);
        translator_emit_class_param_clones(translator, params);
        
        translator_emit_class_body(translator, body, true, class_name, parent_class, "");
        
        translator_write_indent(translator);
        fprintf(translator->output, "return self;\n");
        translator->indent_level--;
        translator_write_indent(translator);
        fprintf(translator->output, "}\n\n");
        return;
    }
    
    char ret_type[64] = {0};
    char method_name[64] = {0};
    const char* p = s;
    size_t n = 0;
    while (*p && *p != ' ' && *p != '\t' && n < sizeof(ret_type) - 1) {
        ret_type[n++] = *p++;
    }
    ret_type[n] = '\0';
    while (*p == ' ' || *p == '\t') p++;
    n = 0;
    while (p < paren && *p && *p != ' ' && *p != '\t' && n < sizeof(method_name) - 1) {
        method_name[n++] = *p++;
    }
    method_name[n] = '\0';
    
    const char* c_ret = get_c_type(ret_type);
    translator_write_indent(translator);
    if (has_params) {
        fprintf(translator->output, "%s %s_%s(%s* self, %s) {\n",
                c_ret, class_name, method_name, class_name, c_params);
    } else {
        fprintf(translator->output, "%s %s_%s(%s* self) {\n",
                c_ret, class_name, method_name, class_name);
    }
    translator->indent_level++;
    
    translator_emit_class_param_clones(translator, params);
    translator_emit_class_body(translator, body, false, class_name, parent_class, ret_type);
    
    translator->indent_level--;
    translator_write_indent(translator);
    fprintf(translator->output, "}\n\n");
}

void translator_translate_class(Translator* translator, ASTNode* node) {
    if (!translator || !node || !node->value) return;
    
    const char* line = node->value;
    
    /* Skip leading whitespace */
    while (*line == ' ' || *line == '\t') line++;
    
    /* Skip public visibility modifier */
    if (strncmp(line, "public ", 7) == 0) {
        line += 7;
        while (*line == ' ' || *line == '\t') line++;
    }
    
    /* Check if this is actually an interface */
    if (translator_is_interface_definition(line)) {
        translator_translate_interface(translator, node);
        return;
    }
    
    /* Check for class definition */
    if (!translator_is_class_definition(line)) {
        /* Not a class, copy as-is */
        translator_write_indent(translator);
        fprintf(translator->output, "%s\n", line);
        return;
    }
    
    /* Extract class name, parent class, and interface */
    char class_name[64] = {0};
    char parent_class[64] = {0};
    char interface_name[64] = {0};
    if (!translator_extract_class_full_info(line, class_name, sizeof(class_name), 
                                            parent_class, sizeof(parent_class),
                                            interface_name, sizeof(interface_name))) {
        fprintf(stderr, "Error: Failed to extract class name\n");
        return;
    }
    
    translator_register_class(translator, class_name, parent_class);
    translator_set_class_interface(translator, class_name, interface_name);
    
    /* Flatten nested classes: Outer.Inner -> Outer_Inner. */
    char* class_text = strdup(node->value);
    ASTNode clean_node;
    if (class_text) {
        char* open = strchr(class_text, '{');
        if (open) {
            int depth = 1;
            char* p = open + 1;
            while (*p) {
                if (*p == '"') {
                    p++;
                    while (*p && *p != '"') {
                        if (*p == '\\' && p[1]) p++;
                        p++;
                    }
                    if (*p) p++;
                    continue;
                }
                if (*p == '{') { depth++; p++; continue; }
                if (*p == '}') {
                    depth--;
                    p++;
                    if (depth == 0) break;
                    continue;
                }
                if (depth == 1 && strncmp(p, "class ", 6) == 0 &&
                    (p == class_text || !(isalnum((unsigned char)p[-1]) || p[-1] == '_'))) {
                    char* ns = p + 6;
                    while (*ns == ' ' || *ns == '\t') ns++;
                    char nested_name[64] = {0};
                    size_t nn = 0;
                    while ((isalnum((unsigned char)*ns) || *ns == '_') && nn < sizeof(nested_name) - 1) {
                        nested_name[nn++] = *ns++;
                    }
                    nested_name[nn] = '\0';
                    char* nopen = strchr(ns, '{');
                    const char* nclose = nopen ? translator_match_brace(nopen) : NULL;
                    if (nested_name[0] && nopen && nclose) {
                        char flat[128] = {0};
                        snprintf(flat, sizeof(flat), "%s_%s", class_name, nested_name);
                        size_t body_len = (size_t)(nclose - (nopen + 1));
                        char* nested_src = (char*)malloc(body_len + strlen(flat) + 32);
                        if (nested_src) {
                            sprintf(nested_src, "class %s {\n%.*s\n}\n", flat, (int)body_len, nopen + 1);
                            ASTNode nested_node;
                            memset(&nested_node, 0, sizeof(nested_node));
                            nested_node.type = NODE_CLASS_DEF;
                            nested_node.value = nested_src;
                            translator_translate_class(translator, &nested_node);
                            free(nested_src);
                        }
                        for (char* r = p; r <= nclose; r++) {
                            if (*r != '\n') *r = ' ';
                        }
                        p = (char*)nclose + 1;
                        continue;
                    }
                }
                p++;
            }
        }
        clean_node = *node;
        clean_node.value = class_text;
        node = &clean_node;
    }
    
    /* Output struct definition */
    translator_write_indent(translator);
    fprintf(translator->output, "typedef struct {\n");
    translator->indent_level++;
    
    /* If has parent class, embed parent struct as first member */
    if (strlen(parent_class) > 0) {
        translator_write_indent(translator);
        fprintf(translator->output, "%s %s;  /* Parent class */\n", parent_class, parent_class);
    }
    
    /* If implements interface, add vtable pointer */
    if (strlen(interface_name) > 0) {
        translator_write_indent(translator);
        fprintf(translator->output, "%sVTable* vtable;  /* Interface vtable */\n", interface_name);
    }
    
    /* Parse class body (multi-line) - first pass: collect fields */
    /* Split node->value by newlines and process each line */
    char* body = strdup(node->value);
    if (body) {
        char* saveptr = NULL;
        char* body_line = strtok_r(body, "\n", &saveptr);
        bool first_line = true;
        int class_depth = 0;
        
        while (body_line) {
            int brace_delta = translator_line_brace_delta(body_line);
            /* Skip first line (class declaration) */
            if (first_line) {
                first_line = false;
                class_depth += brace_delta;
                body_line = strtok_r(NULL, "\n", &saveptr);
                continue;
            }
            
            /* Skip empty lines and closing brace */
            char* trimmed = body_line;
            while (*trimmed == ' ' || *trimmed == '\t') trimmed++;
            
            if (*trimmed == '\0' || *trimmed == '}') {
                class_depth += brace_delta;
                body_line = strtok_r(NULL, "\n", &saveptr);
                continue;
            }
            
            /* Check if it's a field declaration (not a method). Only lines at
             * the class-body top level are fields; locals inside a method or
             * a loop body live at depth >= 2 and used to leak into the struct. */
            if (class_depth == 1 &&
                translator_is_field_declaration(trimmed) &&
                !translator_is_method_definition(translator, trimmed)) {
                /* Parse field: type name; or type name = value; */
                /* Also handle array: type[dims] name; */
                char field_type[32] = {0};
                char field_dims[64] = {0};
                char field_rest[256] = {0};
                int i = 0, j = 0;
                
                /* Skip public prefix */
                if (strncmp(trimmed, "public ", 7) == 0) {
                    i = 7;
                }
                
                /* Extract base type (without array dims) */
                while (trimmed[i] && (isalnum(trimmed[i]) || trimmed[i] == '_') && j < 31) {
                    field_type[j++] = trimmed[i++];
                }
                field_type[j] = '\0';
                
                /* Extract array dimensions [dim1][dim2]... */
                j = 0;
                while (trimmed[i] == '[') {
                    field_dims[j++] = trimmed[i++];
                    while (trimmed[i] && trimmed[i] != ']' && j < 63) {
                        field_dims[j++] = trimmed[i++];
                    }
                    if (trimmed[i] == ']') {
                        field_dims[j++] = trimmed[i++];
                    }
                }
                field_dims[j] = '\0';
                
                /* Skip whitespace */
                while (trimmed[i] == ' ' || trimmed[i] == '\t') i++;
                
                /* Rest of line (field name, initialization, etc.) */
                strncpy(field_rest, &trimmed[i], sizeof(field_rest) - 1);
                field_rest[sizeof(field_rest) - 1] = '\0';
                
                /* Get C type */
                const char* c_type = get_c_type(field_type);
                
                /* Output struct member: type name[dims]; */
                translator_write_indent(translator);
                
                /* Extract field name from field_rest */
                char field_name[64] = {0};
                int k = 0;
                while (field_rest[k] && field_rest[k] != ' ' && field_rest[k] != '\t' && 
                       field_rest[k] != '=' && field_rest[k] != ';' && k < 63) {
                    field_name[k] = field_rest[k];
                    k++;
                }
                field_name[k] = '\0';
                
                /* Output: type name[dims] rest; */
                int dyn_dims = 0;
                bool field_dynamic = translator_dims_all_dynamic(field_dims, &dyn_dims);
                int total_dims = translator_count_dims(field_dims);
                translator_add_class_field(translator, class_name, field_name, field_type,
                                           field_dims, total_dims, field_dynamic);
                if (field_dynamic) {
                    char vec_type[128] = {0};
                    translator_make_vec_type(field_type, dyn_dims, vec_type, sizeof(vec_type));
                    fprintf(translator->output, "%s %s;\n", vec_type, field_name);
                } else {
                    fprintf(translator->output, "%s %s%s", c_type, field_name, field_dims);

                    /* Add rest after field name (initialization, etc.) */
                    const char* after_name = field_rest + k;
                    fprintf(translator->output, "%s", after_name);

                    if (!strchr(after_name, ';')) {
                        fprintf(translator->output, ";");
                    }
                    fprintf(translator->output, "\n");
                }
            }
            
            class_depth += brace_delta;
            body_line = strtok_r(NULL, "\n", &saveptr);
        }
        
        free(body);
    }
    
    /* Close struct */
    translator->indent_level--;
    translator_write_indent(translator);
    fprintf(translator->output, "} %s;\n", class_name);
    fprintf(translator->output, "HUST_VEC_DECLARE(%s, %s)\n", class_name, class_name);
    translator_emit_class_clone(translator, class_name);
    if (strlen(interface_name) > 0) {
        fprintf(translator->output, "static %sVTable %s_%s_vtable;\n",
                interface_name, class_name, interface_name);
    }
    fprintf(translator->output, "\n");
    
    /* Second pass: output methods/constructors outside struct */
    body = strdup(node->value);
    if (body) {
        char* lines[1024];
        int line_count = 0;
        char* saveptr = NULL;
        char* body_line = strtok_r(body, "\n", &saveptr);
        while (body_line && line_count < 1024) {
            lines[line_count++] = body_line;
            body_line = strtok_r(NULL, "\n", &saveptr);
        }
        
        bool has_ctor = false;
        int ctor_count = 0;
        for (int i = 1; i < line_count; i++) {
            char* trimmed = lines[i];
            while (*trimmed == ' ' || *trimmed == '\t') trimmed++;
            if (*trimmed == '\0' || *trimmed == '}') continue;
            if (!translator_is_method_definition(translator, trimmed)) continue;
            
            char sig[256] = {0};
            strncpy(sig, trimmed, sizeof(sig) - 1);
            char* br = strchr(sig, '{');
            if (br) *br = '\0';
            char* se = sig + strlen(sig);
            while (se > sig && (se[-1] == ' ' || se[-1] == '\t')) *--se = '\0';
            
            const char* q = sig;
            while (*q == ' ' || *q == '\t') q++;
            if (strncmp(q, "public ", 7) == 0) q += 7;
            if (strncmp(q, "readonly ", 9) == 0) q += 9;
            while (*q == ' ' || *q == '\t') q++;
            char first[64] = {0};
            size_t fn = 0;
            while (*q && *q != ' ' && *q != '\t' && *q != '(' && fn < sizeof(first) - 1) {
                first[fn++] = *q++;
            }
            first[fn] = '\0';
            while (*q == ' ' || *q == '\t') q++;
            bool is_ctor = (strcmp(first, class_name) == 0 && *q == '(');
            if (is_ctor) {
                has_ctor = true;
                ctor_count++;
            }
            
            char method_body[4096] = {0};
            int depth = 0;
            int j = i + 1;
            const char* open_brace = strchr(trimmed, '{');
            if (open_brace) {
                const char* inline_close = NULL;
                int d = 0;
                for (const char* c = open_brace; *c; c++) {
                    if (*c == '{') d++;
                    else if (*c == '}') {
                        d--;
                        if (d == 0) { inline_close = c; break; }
                    }
                }
                if (inline_close) {
                    /* Single-line body: `public T f(...) { stmt; }` or `{}`.
                     * The closing brace used to be missed, so the parser ate
                     * every following method into this body. */
                    size_t blen = (size_t)(inline_close - (open_brace + 1));
                    if (blen > 0) {
                        char inline_body[1024] = {0};
                        size_t clen = blen < sizeof(inline_body) - 1 ? blen : sizeof(inline_body) - 1;
                        memcpy(inline_body, open_brace + 1, clen);
                        char* ib = inline_body;
                        while (*ib == ' ' || *ib == '\t') ib++;
                        char* ibe = ib + strlen(ib);
                        while (ibe > ib && (ibe[-1] == ' ' || ibe[-1] == '\t')) *--ibe = '\0';
                        if (*ib) {
                            strncat(method_body, ib, sizeof(method_body) - strlen(method_body) - 2);
                            strncat(method_body, "\n", sizeof(method_body) - strlen(method_body) - 1);
                        }
                    }
                    j = i;
                } else {
                    /* Multi-line body; text after '{' on the signature line is
                     * the first body line if it is not empty. */
                    const char* tail = open_brace + 1;
                    char tail_buf[1024] = {0};
                    strncpy(tail_buf, tail, sizeof(tail_buf) - 1);
                    char* tb = tail_buf;
                    while (*tb == ' ' || *tb == '\t') tb++;
                    char* tbe = tb + strlen(tb);
                    while (tbe > tb && (tbe[-1] == ' ' || tbe[-1] == '\t')) *--tbe = '\0';
                    if (*tb) {
                        strncat(method_body, tb, sizeof(method_body) - strlen(method_body) - 2);
                        strncat(method_body, "\n", sizeof(method_body) - strlen(method_body) - 1);
                    }
                    depth = 1;
                }
            } else {
                while (j < line_count && !strchr(lines[j], '{')) j++;
                if (j < line_count) {
                    depth = 1;
                    j++;
                }
            }
            
            for (; j < line_count && depth > 0; j++) {
                char* l = lines[j];
                while (*l == ' ' || *l == '\t') l++;
                depth += translator_line_brace_delta(l);
                if (depth == 0) break;
                strncat(method_body, l, sizeof(method_body) - strlen(method_body) - 2);
                strncat(method_body, "\n", sizeof(method_body) - strlen(method_body) - 1);
            }
            
            translator_emit_class_method(translator, sig, method_body, class_name, is_ctor, parent_class, interface_name);
            i = j;
        }
        
        if (strlen(interface_name) > 0) {
            InterfaceInfo* iface = translator_find_interface(translator, interface_name,
                                                             strlen(interface_name));
            if (iface) {
                fprintf(translator->output, "%s %s_new();\n", class_name, class_name);
                
                for (int mi = 0; mi < iface->method_count; mi++) {
                    InterfaceMethod* im = &iface->methods[mi];
                    char pdecl[256] = {0};
                    char pargs[256] = {0};
                    for (int a = 0; a < im->arity; a++) {
                        char buf[64] = {0};
                        snprintf(buf, sizeof(buf), ", int32_t p%d", a);
                        strncat(pdecl, buf, sizeof(pdecl) - strlen(pdecl) - 1);
                        snprintf(buf, sizeof(buf), ", p%d", a);
                        strncat(pargs, buf, sizeof(pargs) - strlen(pargs) - 1);
                    }
                    if (im->has_return) {
                        fprintf(translator->output,
                                "static int32_t %s_%s_vt(void* self%s) { return (int32_t)%s_%s((%s*)self%s); }\n",
                                class_name, im->name, pdecl,
                                class_name, im->name, class_name, pargs);
                    } else {
                        fprintf(translator->output,
                                "static void %s_%s_vt(void* self%s) { %s_%s((%s*)self%s); }\n",
                                class_name, im->name, pdecl,
                                class_name, im->name, class_name, pargs);
                    }
                }
                
                fprintf(translator->output, "static %sVTable %s_%s_vtable = { ",
                        interface_name, class_name, interface_name);
                for (int mi = 0; mi < iface->method_count; mi++) {
                    if (mi > 0) fprintf(translator->output, ", ");
                    fprintf(translator->output, "%s_%s_vt",
                            class_name, iface->methods[mi].name);
                }
                fprintf(translator->output, " };\n\n");
                
                fprintf(translator->output, "static %s_Handle %s_as_%s(void) {\n",
                        interface_name, class_name, interface_name);
                fprintf(translator->output, "    %s_Handle h;\n", interface_name);
                fprintf(translator->output, "    h.vtable = &%s_%s_vtable;\n",
                        class_name, interface_name);
                fprintf(translator->output, "    %s* p = (%s*)malloc(sizeof(%s));\n",
                        class_name, class_name, class_name);
                fprintf(translator->output, "    if (p) { *p = %s_new(); }\n", class_name);
                fprintf(translator->output, "    h.self = p;\n");
                fprintf(translator->output, "    return h;\n");
                fprintf(translator->output, "}\n\n");
            }
        }
        
        if (ctor_count > 1) {
            fprintf(stderr, "Error: class `%s` declares multiple constructors; Hust allows exactly one constructor.\n", class_name);
            translator->error_count++;
        }
        
        if (!has_ctor) {
            translator_write_indent(translator);
            fprintf(translator->output, "%s %s_new(void) {\n", class_name, class_name);
            translator->indent_level++;
            translator_write_indent(translator);
            fprintf(translator->output, "%s self = {0};\n", class_name);
            if (strlen(interface_name) > 0) {
                translator_write_indent(translator);
                fprintf(translator->output, "self.vtable = &%s_%s_vtable;\n",
                        class_name, interface_name);
            }
            translator_emit_class_field_inits(translator, class_name);
            translator_write_indent(translator);
            fprintf(translator->output, "return self;\n");
            translator->indent_level--;
            translator_write_indent(translator);
            fprintf(translator->output, "}\n\n");
        }
        
        free(body);
    }
    
    free(class_text);
}

/* Translate interface definition */
void translator_translate_interface(Translator* translator, ASTNode* node) {
    if (!translator || !node || !node->value) return;
    
    const char* line = node->value;
    
    /* Skip leading whitespace */
    while (*line == ' ' || *line == '\t') line++;
    
    /* Shape interfaces must contain names only, never type words. */
    if (strstr(line, " void ") || strstr(line, " i32 ") ||
        strstr(line, " i64 ") || strstr(line, " i16 ") ||
        strstr(line, " f32 ") || strstr(line, " f64 ") ||
        strstr(line, " bool ") || strstr(line, " char ") ||
        strstr(line, " String ") || strstr(line, " usize ") ||
        strstr(line, "(void ") || strstr(line, "public void ") ||
        strstr(line, "public i32 ") || strstr(line, "public String ")) {
        fprintf(stderr, "Error: interface body must contain names only, not type words.\n");
        translator->error_count++;
        return;
    }
    
    /* Check for interface definition */
    if (!translator_is_interface_definition(line)) {
        /* Not an interface, copy as-is */
        translator_write_indent(translator);
        fprintf(translator->output, "%s\n", line);
        return;
    }
    
    /* Extract interface name */
    char interface_name[64] = {0};
    const char* p = line + 10;  /* Skip "interface " */
    while (*p == ' ' || *p == '\t') p++;
    
    int j = 0;
    while (*p && *p != ' ' && *p != '\t' && *p != '{' && j < 63) {
        interface_name[j++] = *p++;
    }
    interface_name[j] = '\0';
    
    InterfaceInfo* iface = translator_register_interface(translator, interface_name);
    
    /* Output vtable struct */
    translator_write_indent(translator);
    fprintf(translator->output, "/* Interface vtable: %s */\n", interface_name);
    translator_write_indent(translator);
    fprintf(translator->output, "typedef struct {\n");
    translator->indent_level++;
    
    /* Parse interface body and generate vtable entries */
    char* body = strdup(node->value);
    if (body) {
        char* saveptr = NULL;
        char* body_line = strtok_r(body, "\n", &saveptr);
        bool first_line = true;
        
        while (body_line) {
            /* Skip first line (interface declaration) */
            if (first_line) {
                first_line = false;
                body_line = strtok_r(NULL, "\n", &saveptr);
                continue;
            }
            
            /* Skip empty lines and closing brace */
            char* trimmed = body_line;
            while (*trimmed == ' ' || *trimmed == '\t') trimmed++;
            
            if (*trimmed == '\0' || *trimmed == '}') {
                body_line = strtok_r(NULL, "\n", &saveptr);
                continue;
            }
            
            /* Parse method signature: [public] [return_type] method_name(params); */
            char ret_type[32] = {0};
            char method_name[64] = {0};
            char params[256] = {0};
            int i = 0, j = 0;
            
            /* Skip public prefix */
            if (strncmp(trimmed, "public ", 7) == 0) {
                i = 7;
            }
            
            /* Skip whitespace */
            while (trimmed[i] == ' ' || trimmed[i] == '\t') i++;
            
            /* Check if there's a return type (identifier before method name) */
            const char* p = trimmed + i;
            char first_word[32] = {0};
            j = 0;
            while (*p && *p != ' ' && *p != '\t' && *p != '(' && j < 31) {
                first_word[j++] = *p++;
            }
            first_word[j] = '\0';
            
            /* Check if next non-space char is '(' - if so, no return type (void) */
            const char* after_first = p;
            while (*after_first == ' ' || *after_first == '\t') after_first++;
            
            if (*after_first == '(') {
                /* No return type, default to void */
                strcpy(ret_type, "void");
                strcpy(method_name, first_word);
                i = after_first - trimmed;
            } else {
                /* Has return type - first_word is return type, now get method name */
                strcpy(ret_type, first_word);
                
                /* Skip whitespace after return type */
                while (*p == ' ' || *p == '\t') p++;
                
                /* Extract method name */
                j = 0;
                while (*p && *p != '(' && *p != ' ' && *p != '\t' && *p != ';' && j < 63) {
                    method_name[j++] = *p++;
                }
                method_name[j] = '\0';
                
                /* Update i to point to after method name */
                i = p - trimmed;
            }
            
            /* Skip to parameters */
            while (trimmed[i] && trimmed[i] != '(') i++;
            if (trimmed[i] == '(') i++;
            
            /* Extract parameters */
            j = 0;
            while (trimmed[i] && trimmed[i] != ')' && j < 255) {
                params[j++] = trimmed[i++];
            }
            params[j] = '\0';
            
            /* Get C return type - handle special interface types */
            const char* c_ret_type = get_c_type(ret_type);
            
            /* Check if type was mapped (get_c_type returns input for unknown types) */
            if (strcmp(c_ret_type, ret_type) == 0) {
                /* Type was not mapped - check for special interface types */
                if (strcmp(ret_type, "areaSize") == 0 ||
                    strcmp(ret_type, "indexNumber") == 0 ||
                    strcmp(ret_type, "faceArea") == 0) {
                    c_ret_type = "int32_t";  /* Default to i32 for size types */
                } else if (strcmp(ret_type, "void") != 0) {
                    /* Unknown non-void type, default to int32_t */
                    c_ret_type = "int32_t";
                }
            }
            
            /* Generate function pointer: return_type (*method_name)(self, params) */
            char c_params[256] = {0};
            int arity = 0;
            const char* pp = params;
            while (*pp) {
                const char* comma = strchr(pp, ',');
                size_t plen = comma ? (size_t)(comma - pp) : strlen(pp);
                char token[64] = {0};
                if (plen >= sizeof(token)) plen = sizeof(token) - 1;
                memcpy(token, pp, plen);
                token[plen] = '\0';
                char* ts = token;
                while (*ts == ' ' || *ts == '\t') ts++;
                char* te = ts + strlen(ts);
                while (te > ts && (te[-1] == ' ' || te[-1] == '\t')) *--te = '\0';
                if (*ts) {
                    if (arity > 0) strncat(c_params, ", ", sizeof(c_params) - strlen(c_params) - 1);
                    strncat(c_params, "int32_t ", sizeof(c_params) - strlen(c_params) - 1);
                    strncat(c_params, ts, sizeof(c_params) - strlen(c_params) - 1);
                    arity++;
                }
                if (!comma) break;
                pp = comma + 1;
            }
            
            if (iface && iface->method_count < 32) {
                InterfaceMethod* im = &iface->methods[iface->method_count++];
                strncpy(im->name, method_name, sizeof(im->name) - 1);
                im->arity = arity;
                im->has_return = (strcmp(ret_type, "void") != 0);
            }
            
            translator_write_indent(translator);
            if (strlen(c_params) > 0) {
                fprintf(translator->output, "%s (*%s)(void* self, %s);\n", c_ret_type, method_name, c_params);
            } else {
                fprintf(translator->output, "%s (*%s)(void* self);\n", c_ret_type, method_name);
            }
            
            body_line = strtok_r(NULL, "\n", &saveptr);
        }
        free(body);
    }
    
    translator->indent_level--;
    translator_write_indent(translator);
    fprintf(translator->output, "} %sVTable;\n", interface_name);
    fprintf(translator->output, "typedef struct { %sVTable* vtable; void* self; } %s_Handle;\n",
            interface_name, interface_name);
    fprintf(translator->output, "HUST_VEC_DECLARE(%s_Handle, %s_Handle)\n\n",
            interface_name, interface_name);
}

/* Translate enum definition */
void translator_translate_enum(Translator* translator, ASTNode* node) {
    if (!translator || !node || !node->value) return;
    
    const char* line = node->value;
    
    /* Skip leading whitespace */
    while (*line == ' ' || *line == '\t') line++;
    
    /* Check for enum definition */
    if (!translator_is_enum_definition(line)) {
        /* Not an enum, copy as-is */
        translator_write_indent(translator);
        fprintf(translator->output, "%s\n", line);
        return;
    }
    
    /* Extract enum name */
    char enum_name[64] = {0};
    const char* p = line + 5;  /* Skip "enum " */
    while (*p == ' ' || *p == '\t') p++;
    
    int j = 0;
    while (*p && *p != ' ' && *p != '\t' && *p != '{' && j < 63) {
        enum_name[j++] = *p++;
    }
    enum_name[j] = '\0';
    
    translator_register_enum(translator, enum_name);
    
    /* Output enum comment */
    translator_write_indent(translator);
    fprintf(translator->output, "/* Enum: %s */\n", enum_name);
    
    /* Parse enum body and generate variants */
    char* body = strdup(node->value);
    if (body) {
        char* saveptr = NULL;
        char* body_line = strtok_r(body, "\n", &saveptr);
        bool first_line = true;
        
        /* Collect all variant names first */
        char variants[64][64] = {0};  /* Max 64 variants, 64 chars each */
        int variant_count = 0;
        
        while (body_line && variant_count < 64) {
            /* Skip first line (enum declaration) */
            if (first_line) {
                first_line = false;
                body_line = strtok_r(NULL, "\n", &saveptr);
                continue;
            }
            
            /* Skip empty lines and closing brace */
            char* trimmed = body_line;
            while (*trimmed == ' ' || *trimmed == '\t') trimmed++;
            
            if (*trimmed == '\0' || *trimmed == '}') {
                body_line = strtok_r(NULL, "\n", &saveptr);
                continue;
            }
            
            /* Parse variant name (may have trailing comma) */
            char variant_name[64] = {0};
            int i = 0, k = 0;
            
            /* Skip whitespace */
            while (trimmed[i] == ' ' || trimmed[i] == '\t') i++;
            
            /* Extract variant name */
            while (trimmed[i] && trimmed[i] != ',' && trimmed[i] != ' ' && 
                   trimmed[i] != '\t' && trimmed[i] != '\n' && k < 63) {
                variant_name[k++] = trimmed[i++];
            }
            variant_name[k] = '\0';
            
            /* Store variant if valid */
            if (strlen(variant_name) > 0) {
                strncpy(variants[variant_count], variant_name, 63);
                variants[variant_count][63] = '\0';
                variant_count++;
            }
            
            body_line = strtok_r(NULL, "\n", &saveptr);
        }
        
        /* Output typedef enum with all variants */
        translator_write_indent(translator);
        fprintf(translator->output, "typedef enum {\n");
        translator->indent_level++;
        
        for (int v = 0; v < variant_count; v++) {
            translator_write_indent(translator);
            if (v == 0) {
                /* First variant gets explicit value 0 */
                fprintf(translator->output, "%s_%s = 0", enum_name, variants[v]);
            } else {
                fprintf(translator->output, "%s_%s", enum_name, variants[v]);
            }
            
            /* Add comma if not last variant */
            if (v < variant_count - 1) {
                fprintf(translator->output, ",\n");
            } else {
                fprintf(translator->output, "\n");
            }
        }
        
        translator->indent_level--;
        translator_write_indent(translator);
        fprintf(translator->output, "} %s;\n", enum_name);
        fprintf(translator->output, "\n");
        
        free(body);
    }
}

/* Helper: Check if line contains array length method call */
static bool translator_is_array_length_call(const char* line) {
    if (!line) return false;
    
    /* Look for pattern: arr.len() or arr.length() */
    if (strstr(line, ".len()") || strstr(line, ".length()")) {
        return true;
    }
    
    return false;
}

/* Helper: Translate array length call */
static void translator_translate_array_length(Translator* translator, const char* line) {
    if (!translator || !line) return;
    
    /* Extract array name from arr.len() or arr.length() */
    char arr_name[64] = {0};
    const char* p = line;
    
    /* Skip leading whitespace */
    while (*p == ' ' || *p == '\t') p++;
    
    /* Extract array name (before .len() or .length()) */
    int j = 0;
    while (*p && *p != '.' && *p != ' ' && *p != '\t' && j < 63) {
        arr_name[j++] = *p++;
    }
    arr_name[j] = '\0';
    
    /* Check if this is an assignment: x = arr.len(); */
    const char* eq = strchr(line, '=');
    if (eq) {
        /* Extract left side */
        char left[64] = {0};
        const char* left_start = line;
        while (*left_start == ' ' || *left_start == '\t') left_start++;
        
        int k = 0;
        while (left_start < eq && *left_start != ' ' && *left_start != '\t' && k < 63) {
            left[k++] = *left_start++;
        }
        left[k] = '\0';
        
        /* Output: HustVec_i32_len(&arr) for dynamic arrays */
        translator_write_indent(translator);
        fprintf(translator->output, "%s = HustVec_i32_len(&%s);\n", left, arr_name);
    } else {
        /* Just output the expression */
        translator_write_indent(translator);
        fprintf(translator->output, "HustVec_i32_len(&%s)\n", arr_name);
    }
}

/* Helper: Check if line contains array push method call */
static bool translator_is_array_push_call(const char* line) {
    if (!line) return false;
    
    /* Look for pattern: arr.push(value) */
    if (strstr(line, ".push(")) {
        /* Push call detected */
        return true;
    }
    
    return false;
}

/* Helper: Translate array push call */
static void translator_translate_array_push(Translator* translator, const char* line) {
    if (!translator || !line) return;
    
    const char* push_pos = strstr(line, ".push(");
    if (!push_pos) return;
    
    char obj[256] = {0};
    size_t obj_len = (size_t)(push_pos - line);
    if (obj_len >= sizeof(obj)) obj_len = sizeof(obj) - 1;
    memcpy(obj, line, obj_len);
    obj[obj_len] = '\0';
    
    char* os = obj;
    while (*os == ' ' || *os == '\t') os++;
    char* oe = os + strlen(os);
    while (oe > os && (oe[-1] == ' ' || oe[-1] == '\t')) *--oe = '\0';
    memmove(obj, os, strlen(os) + 1);
    
    const char* args = push_pos + 6;
    char value[256] = {0};
    int j = 0;
    int depth = 1;
    while (*args && depth > 0 && j < 255) {
        if (*args == '(') depth++;
        else if (*args == ')') {
            depth--;
            if (depth == 0) break;
        }
        value[j++] = *args++;
    }
    value[j] = '\0';
    
    char* val_trim = value;
    while (*val_trim == ' ' || *val_trim == '\t') val_trim++;
    char* ve = val_trim + strlen(val_trim);
    while (ve > val_trim && (ve[-1] == ' ' || ve[-1] == '\t')) *--ve = '\0';
    
    const ArrayInfo* info = NULL;
    int remaining = 0;
    bool resolved = translator_resolve_array_expr(translator, obj, &info, &remaining);
    
    char vec_type[128] = {0};
    char elem_value[300] = {0};
    
    if (resolved) {
        translator_make_vec_type(info->elem_type, remaining, vec_type, sizeof(vec_type));
        if (strcmp(val_trim, "[]") == 0 && remaining >= 2) {
            char inner_type[128] = {0};
            translator_make_vec_type(info->elem_type, remaining - 1,
                                     inner_type, sizeof(inner_type));
            snprintf(elem_value, sizeof(elem_value), "%s_new()", inner_type);
        } else if (strcmp(info->elem_type, "String") == 0 && val_trim[0] == '"') {
            snprintf(elem_value, sizeof(elem_value), "HustString_new(%s)", val_trim);
        } else if (strncmp(val_trim, "new ", 4) == 0) {
            char new_cls[64] = {0};
            const char* q = val_trim + 4;
            size_t nn = 0;
            while ((isalnum((unsigned char)*q) || *q == '_') && nn < sizeof(new_cls) - 1) {
                new_cls[nn++] = *q++;
            }
            new_cls[nn] = '\0';
            while (*q == ' ' || *q == '\t') q++;
            char args[256] = {0};
            if (*q == '(') {
                const char* close = strrchr(q, ')');
                if (close) {
                    size_t alen = (size_t)(close - (q + 1));
                    if (alen >= sizeof(args)) alen = sizeof(args) - 1;
                    memcpy(args, q + 1, alen);
                    args[alen] = '\0';
                }
            }
            snprintf(elem_value, sizeof(elem_value), "%s_new(%s)", new_cls, args);
        } else {
            strncpy(elem_value, val_trim, sizeof(elem_value) - 1);
        }
    } else {
        strncpy(vec_type, "HustVec_i32", sizeof(vec_type) - 1);
        strncpy(elem_value, val_trim, sizeof(elem_value) - 1);
    }
    
    if (resolved &&
        translator_is_known_class(translator, info->elem_type, strlen(info->elem_type)) &&
        translator_class_has_deep_fields(translator, info->elem_type) &&
        !translator_expr_is_no_clone(elem_value, info->elem_type)) {
        char wrapped[320] = {0};
        snprintf(wrapped, sizeof(wrapped), "%s_clone(%s)", info->elem_type, elem_value);
        strncpy(elem_value, wrapped, sizeof(elem_value) - 1);
        elem_value[sizeof(elem_value) - 1] = '\0';
    }

    translator_write_indent(translator);
    fprintf(translator->output, "%s_push(&%s, %s);\n",
            vec_type, obj, elem_value);
}

/* Helper: Check if line contains string concatenation */
static bool translator_is_string_concat(const char* line) {
    if (!line) return false;
    
    /* Look for pattern: String var = s1 + s2 or var = s1 + s2 */
    /* Check if line contains + and String type declaration */
    if (!strchr(line, '+')) return false;
    
    /* Must have assignment */
    if (!strchr(line, '=')) return false;
    
    /* Check for String type declaration: "String " at start */
    const char* p = line;
    while (*p == ' ' || *p == '\t') p++;
    if (strncmp(p, "String ", 7) == 0) return true;
    
    /* Check for array subscript - if present, not string concat */
    if (strchr(line, '[') && strchr(line, ']')) return false;
    
    /* Otherwise, not string concat (conservative) */
    return false;
}

/* Helper: Translate string concatenation */
static void translator_translate_string_concat(Translator* translator, const char* line) {
    if (!translator || !line) return;
    
    /* Parse: String result = s1 + s2 + s3... */
    /* or: result = s1 + s2 */
    
    char result_var[64] = {0};
    
    /* Check if this is a declaration or assignment */
    const char* eq = strchr(line, '=');
    if (!eq) return;
    
    /* Extract result variable */
    const char* var_start = line;
    while (*var_start == ' ' || *var_start == '\t') var_start++;
    
    /* Skip "String " if present */
    if (strncmp(var_start, "String ", 7) == 0) {
        var_start += 7;
    }
    
    int j = 0;
    while (var_start < eq && *var_start != ' ' && *var_start != '\t' && j < 63) {
        result_var[j++] = *var_start++;
    }
    result_var[j] = '\0';
    
    /* Extract operands (after =) */
    const char* op_start = eq + 1;
    while (*op_start == ' ' || *op_start == '\t') op_start++;
    
    /* Parse operands separated by + */
    /* For now, simple approach: split by + and create nested concat calls */
    
    /* Count operands */
    int operand_count = 1;
    for (const char* p = op_start; *p; p++) {
        if (*p == '+') operand_count++;
    }
    
    /* Build concat expression */
    /* For 2 operands: HustString_concat(s1, s2) */
    /* For 3+ operands: HustString_concat(HustString_concat(s1, s2), s3) */
    
    char concat_expr[512] = {0};
    char* expr_ptr = concat_expr;
    size_t remaining = sizeof(concat_expr) - 1;
    
    /* Parse first operand */
    char operand[64] = {0};
    j = 0;
    const char* p = op_start;
    while (*p && *p != '+' && *p != ';' && j < 63) {
        operand[j++] = *p++;
    }
    operand[j] = '\0';
    
    /* Trim whitespace */
    char* op_trim = operand;
    while (*op_trim == ' ' || *op_trim == '\t') op_trim++;
    size_t op_len = strlen(op_trim);
    while (op_len > 0 && (op_trim[op_len-1] == ' ' || op_trim[op_len-1] == '\t')) {
        op_trim[--op_len] = '\0';
    }
    
    /* Check if operand is a string literal */
    if (op_trim[0] == '"') {
        snprintf(expr_ptr, remaining, "HustString_new(%s)", op_trim);
    } else {
        snprintf(expr_ptr, remaining, "%s", op_trim);
    }
    
    expr_ptr += strlen(expr_ptr);
    remaining -= strlen(expr_ptr);
    
    /* Process remaining operands */
    while (*p && *p != ';') {
        if (*p == '+') {
            p++;
            while (*p == ' ' || *p == '\t') p++;
            
            /* Parse next operand */
            j = 0;
            while (*p && *p != '+' && *p != ';' && j < 63) {
                operand[j++] = *p++;
            }
            operand[j] = '\0';
            
            /* Trim whitespace */
            op_trim = operand;
            while (*op_trim == ' ' || *op_trim == '\t') op_trim++;
            op_len = strlen(op_trim);
            while (op_len > 0 && (op_trim[op_len-1] == ' ' || op_trim[op_len-1] == '\t')) {
                op_trim[--op_len] = '\0';
            }
            
            /* Build concat call */
            char temp[512] = {0};
            if (op_trim[0] == '"') {
                snprintf(temp, sizeof(temp), "HustString_concat(%s, HustString_new(%s))", concat_expr, op_trim);
            } else {
                snprintf(temp, sizeof(temp), "HustString_concat(%s, %s)", concat_expr, op_trim);
            }
            strncpy(concat_expr, temp, sizeof(concat_expr) - 1);
            concat_expr[sizeof(concat_expr) - 1] = '\0';
            expr_ptr = concat_expr + strlen(concat_expr);
            remaining = sizeof(concat_expr) - 1 - strlen(concat_expr);
        } else {
            p++;
        }
    }
    
    /* Output declaration/assignment */
    translator_write_indent(translator);
    
    /* Check if this is a new declaration */
    if (strstr(line, "String ") && strstr(line, "String ") < eq) {
        /* New declaration: HustString* result = concat_expr; */
        fprintf(translator->output, "HustString* %s = %s;\n", result_var, concat_expr);
    } else {
        /* Assignment: result = concat_expr; */
        fprintf(translator->output, "%s = %s;\n", result_var, concat_expr);
    }
}

/* Helper: Check if line contains string comparison */
static bool translator_is_string_comparison(const char* line) {
    if (!line) return false;
    
    /* Look for pattern: s1 == s2 or s1 != s2 */
    if ((strstr(line, "==") || strstr(line, "!=")) && !strstr(line, "String ")) {
        return true;
    }
    
    return false;
}

/* Helper: Translate string comparison */
static void translator_translate_string_comparison(Translator* translator, const char* line) {
    if (!translator || !line) return;
    
    /* Parse: if (s1 == s2) or bool eq = (s1 == s2) */
    /* Convert to: HustString_equals(s1, s2) */
    
    /* Find == or != */
    const char* op = strstr(line, "==");
    bool is_equal = true;
    if (!op) {
        op = strstr(line, "!=");
        is_equal = false;
    }
    if (!op) return;
    
    /* Extract left operand */
    char left[64] = {0};
    const char* left_start = line;
    while (*left_start == ' ' || *left_start == '\t') left_start++;
    
    /* Skip if( if present */
    if (strncmp(left_start, "if (", 4) == 0) {
        left_start += 4;
    } else if (strncmp(left_start, "if(", 3) == 0) {
        left_start += 3;
    }
    
    int j = 0;
    while (left_start < op && *left_start != ' ' && *left_start != '\t' && *left_start != '(' && j < 63) {
        left[j++] = *left_start++;
    }
    left[j] = '\0';
    
    /* Extract right operand */
    char right[64] = {0};
    const char* right_start = op + 2;
    while (*right_start == ' ' || *right_start == '\t') right_start++;
    
    j = 0;
    while (*right_start && *right_start != ')' && *right_start != ' ' && *right_start != '\t' && *right_start != ';' && *right_start != '{' && j < 63) {
        right[j++] = *right_start++;
    }
    right[j] = '\0';
    
    /* Trim whitespace */
    char* left_trim = left;
    while (*left_trim == ' ' || *left_trim == '\t') left_trim++;
    size_t left_len = strlen(left_trim);
    while (left_len > 0 && (left_trim[left_len-1] == ' ' || left_trim[left_len-1] == '\t')) {
        left_trim[--left_len] = '\0';
    }
    
    char* right_trim = right;
    while (*right_trim == ' ' || *right_trim == '\t') right_trim++;
    size_t right_len = strlen(right_trim);
    while (right_len > 0 && (right_trim[right_len-1] == ' ' || right_trim[right_len-1] == '\t')) {
        right_trim[--right_len] = '\0';
    }
    
    /* Build comparison expression */
    translator_write_indent(translator);
    
    /* Check if this is an if statement */
    if (strstr(line, "if") && strstr(line, "if") < op) {
        /* if statement: if (HustString_equals(s1, s2)) { */
        if (is_equal) {
            fprintf(translator->output, "if (HustString_equals(%s, %s)) {\n", left_trim, right_trim);
        } else {
            fprintf(translator->output, "if (!HustString_equals(%s, %s)) {\n", left_trim, right_trim);
        }
        translator->indent_level++;
    } else {
        /* Assignment: bool eq = HustString_equals(s1, s2); */
        /* Extract result variable if present */
        const char* eq_sign = strchr(line, '=');
        if (eq_sign && eq_sign < op) {
            char result_var[64] = {0};
            const char* var_start = line;
            while (*var_start == ' ' || *var_start == '\t') var_start++;
            
            /* Skip bool or other type */
            while (*var_start && *var_start != ' ' && *var_start != '\t') var_start++;
            while (*var_start == ' ' || *var_start == '\t') var_start++;
            
            j = 0;
            while (var_start < eq_sign && *var_start != ' ' && *var_start != '\t' && j < 63) {
                result_var[j++] = *var_start++;
            }
            result_var[j] = '\0';
            
            if (strlen(result_var) > 0) {
                if (is_equal) {
                    fprintf(translator->output, "bool %s = HustString_equals(%s, %s);\n", result_var, left_trim, right_trim);
                } else {
                    fprintf(translator->output, "bool %s = !HustString_equals(%s, %s);\n", result_var, left_trim, right_trim);
                }
            } else {
                /* Just output the expression */
                if (is_equal) {
                    fprintf(translator->output, "HustString_equals(%s, %s);\n", left_trim, right_trim);
                } else {
                    fprintf(translator->output, "!HustString_equals(%s, %s);\n", left_trim, right_trim);
                }
            }
        } else {
            /* Just output the expression */
            if (is_equal) {
                fprintf(translator->output, "HustString_equals(%s, %s);\n", left_trim, right_trim);
            } else {
                fprintf(translator->output, "!HustString_equals(%s, %s);\n", left_trim, right_trim);
            }
        }
    }
}

/* Helper: Check if line contains string method call */
static bool translator_is_string_method_call(const char* line) {
    if (!line) return false;
    
    /* Look for pattern: str.method() or str.method(args) */
    /* Common string methods: length, to_upper, to_lower, trim, etc. */
    
    const char* dot = strchr(line, '.');
    if (!dot) return false;
    
    /* Check for known string methods */
    if (strstr(line, ".length()") ||
        strstr(line, ".len()") ||
        strstr(line, ".to_upper()") ||
        strstr(line, ".to_lower()") ||
        strstr(line, ".trim()") ||
        strstr(line, ".is_empty()")) {
        return true;
    }
    
    return false;
}

/* Helper: Translate string method call */
static void translator_translate_string_method(Translator* translator, const char* line) {
    if (!translator || !line) return;
    
    /* Extract string variable and method name */
    char str_var[64] = {0};
    char method_name[64] = {0};
    
    const char* dot = strchr(line, '.');
    if (!dot) return;
    
    /* Extract string variable (before dot) */
    const char* var_start = line;
    while (*var_start == ' ' || *var_start == '\t') var_start++;
    
    /* Skip if( if present */
    if (strncmp(var_start, "if (", 4) == 0) {
        var_start += 4;
    } else if (strncmp(var_start, "if(", 3) == 0) {
        var_start += 3;
    }
    
    /* Skip type declarations */
    if (strncmp(var_start, "bool ", 5) == 0) {
        var_start += 5;
    } else if (strncmp(var_start, "i32 ", 4) == 0) {
        var_start += 4;
    } else if (strncmp(var_start, "String ", 7) == 0) {
        var_start += 7;
    }
    
    /* Skip assignment if present */
    const char* eq = strchr(var_start, '=');
    if (eq && eq < dot) {
        var_start = eq + 1;
        while (*var_start == ' ' || *var_start == '\t') var_start++;
    }
    
    int j = 0;
    while (var_start < dot && *var_start != ' ' && *var_start != '\t' && j < 63) {
        str_var[j++] = *var_start++;
    }
    str_var[j] = '\0';
    
    /* Trim whitespace */
    char* var_trim = str_var;
    while (*var_trim == ' ' || *var_trim == '\t') var_trim++;
    size_t var_len = strlen(var_trim);
    while (var_len > 0 && (var_trim[var_len-1] == ' ' || var_trim[var_len-1] == '\t')) {
        var_trim[--var_len] = '\0';
    }
    
    /* Extract method name (after dot, before () */
    const char* method_start = dot + 1;
    j = 0;
    while (*method_start && *method_start != '(' && *method_start != ')' && j < 63) {
        method_name[j++] = *method_start++;
    }
    method_name[j] = '\0';
    
    /* Map method name to C function */
    const char* c_function = NULL;
    if (strcmp(method_name, "length") == 0 || strcmp(method_name, "len") == 0) {
        c_function = "HustString_length";
    } else if (strcmp(method_name, "to_upper") == 0) {
        c_function = "HustString_to_upper";
    } else if (strcmp(method_name, "to_lower") == 0) {
        c_function = "HustString_to_lower";
    } else if (strcmp(method_name, "trim") == 0) {
        c_function = "HustString_trim";
    } else if (strcmp(method_name, "is_empty") == 0) {
        c_function = "HustString_is_empty";
    }
    
    if (!c_function) {
        /* Unknown method, output as comment */
        translator_write_indent(translator);
        fprintf(translator->output, "/* TODO: %s.%s() */\n", var_trim, method_name);
        return;
    }
    
    /* Check if this is an if statement */
    if (strstr(line, "if") && strstr(line, "if") < dot) {
        /* if statement: if (HustString_length(s) > 0) { */
        /* For now, just output the function call */
        translator_write_indent(translator);
        fprintf(translator->output, "if (%s(%s)) {\n", c_function, var_trim);
        translator->indent_level++;
    } else {
        /* Assignment or expression */
        /* Check for result variable */
        const char* eq_sign = strchr(line, '=');
        if (eq_sign && eq_sign < dot) {
            /* Extract result variable */
            char result_var[64] = {0};
            const char* var_start2 = line;
            while (*var_start2 == ' ' || *var_start2 == '\t') var_start2++;
            
            /* Skip type */
            while (*var_start2 && *var_start2 != ' ' && *var_start2 != '\t') var_start2++;
            while (*var_start2 == ' ' || *var_start2 == '\t') var_start2++;
            
            j = 0;
            while (var_start2 < eq_sign && *var_start2 != ' ' && *var_start2 != '\t' && j < 63) {
                result_var[j++] = *var_start2++;
            }
            result_var[j] = '\0';
            
            /* Determine result type */
            const char* result_type = "int32_t";  /* Default for length */
            if (strcmp(method_name, "to_upper") == 0 || strcmp(method_name, "to_lower") == 0 || strcmp(method_name, "trim") == 0) {
                result_type = "HustString*";
            } else if (strcmp(method_name, "is_empty") == 0) {
                result_type = "bool";
            }
            
            if (strlen(result_var) > 0) {
                translator_write_indent(translator);
                fprintf(translator->output, "%s %s = %s(%s);\n", result_type, result_var, c_function, var_trim);
            } else {
                translator_write_indent(translator);
                fprintf(translator->output, "%s(%s);\n", c_function, var_trim);
            }
        } else {
            /* Just the expression */
            translator_write_indent(translator);
            fprintf(translator->output, "%s(%s);\n", c_function, var_trim);
        }
    }
}

/* Helper: Convert method call to C function call with proper type detection */
static void translator_convert_method_call_advanced(const char* obj_name, const char* obj_type, const char* method_call, char* c_call, size_t c_call_size) {
    if (!obj_name || !method_call || !c_call || c_call_size == 0) return;
    
    /* Extract method name and args from method_call */
    char method_name[64] = {0};
    char args[256] = {0};
    
    int i = 0, j = 0;
    while (method_call[i] && method_call[i] != '(' && j < 63) {
        method_name[j++] = method_call[i++];
    }
    method_name[j] = '\0';
    
    /* Skip ( */
    if (method_call[i] == '(') i++;
    
    /* Extract args */
    j = 0;
    while (method_call[i] && method_call[i] != ')' && j < 255) {
        args[j++] = method_call[i++];
    }
    args[j] = '\0';
    
    /* Trim whitespace from args */
    char* args_trim = args;
    while (*args_trim == ' ' || *args_trim == '\t') args_trim++;
    size_t args_len = strlen(args_trim);
    while (args_len > 0 && (args_trim[args_len-1] == ' ' || args_trim[args_len-1] == '\t')) {
        args_trim[--args_len] = '\0';
    }
    
    /* Build C function call: Type_method(obj, args) or vtable dispatch */
    if (obj_type && strlen(obj_type) > 0) {
        /* Check if this is an interface type (vtable dispatch) */
        if (strstr(obj_type, "VTable") || strstr(obj_type, "Interface")) {
            /* Interface method call: obj->vtable->method(obj, args) */
            if (strlen(args_trim) > 0) {
                snprintf(c_call, c_call_size, "%s->vtable->%s(%s, %s)", obj_name, method_name, obj_name, args_trim);
            } else {
                snprintf(c_call, c_call_size, "%s->vtable->%s(%s)", obj_name, method_name, obj_name);
            }
        } else {
            /* Use provided type */
            if (strlen(args_trim) > 0) {
                snprintf(c_call, c_call_size, "%s_%s(%s, %s)", obj_type, method_name, obj_name, args_trim);
            } else {
                snprintf(c_call, c_call_size, "%s_%s(%s)", obj_type, method_name, obj_name);
            }
        }
    } else {
        /* Fallback: use obj_name as type (not ideal but works for simple cases) */
        if (strlen(args_trim) > 0) {
            snprintf(c_call, c_call_size, "%s_%s(%s, %s)", obj_name, method_name, obj_name, args_trim);
        } else {
            snprintf(c_call, c_call_size, "%s_%s(%s)", obj_name, method_name, obj_name);
        }
    }
}

/* Helper: Check if line contains method call with assignment */
static bool translator_is_method_call_assignment(const char* line) {
    if (!line) return false;
    
    /* Look for pattern: var = obj.method(args) or type var = obj.method(args) */
    const char* eq = strchr(line, '=');
    if (!eq) return false;
    
    /* Check if there's a . after = */
    const char* dot = strchr(eq, '.');
    if (!dot) return false;
    
    /* Check if there's a ( after . */
    const char* paren = strchr(dot, '(');
    if (!paren) return false;
    
    return true;
}

/* Helper: Translate method call with assignment */
static void translator_translate_method_call_assignment(Translator* translator, const char* line) {
    if (!translator || !line) return;
    
    /* Parse: [type] result = obj.method(args) */
    char result_var[64] = {0};
    char result_type[32] = {0};
    char obj_name[64] = {0};
    char method_call[256] = {0};
    
    const char* eq = strchr(line, '=');
    if (!eq) return;
    
    /* Extract result variable and type (before =) */
    const char* var_start = line;
    while (*var_start == ' ' || *var_start == '\t') var_start++;
    
    /* Check for type declaration */
    if (strncmp(var_start, "i32 ", 4) == 0) {
        strncpy(result_type, "int32_t", sizeof(result_type) - 1);
        var_start += 4;
    } else if (strncmp(var_start, "i64 ", 4) == 0) {
        strncpy(result_type, "int64_t", sizeof(result_type) - 1);
        var_start += 4;
    } else if (strncmp(var_start, "f32 ", 4) == 0) {
        strncpy(result_type, "float", sizeof(result_type) - 1);
        var_start += 4;
    } else if (strncmp(var_start, "f64 ", 4) == 0) {
        strncpy(result_type, "double", sizeof(result_type) - 1);
        var_start += 4;
    } else if (strncmp(var_start, "bool ", 5) == 0) {
        strncpy(result_type, "bool", sizeof(result_type) - 1);
        var_start += 5;
    } else if (strncmp(var_start, "char ", 5) == 0) {
        strncpy(result_type, "char", sizeof(result_type) - 1);
        var_start += 5;
    } else if (strncmp(var_start, "String ", 7) == 0) {
        strncpy(result_type, "HustString*", sizeof(result_type) - 1);
        var_start += 7;
    } else {
        /* No type declaration, just variable */
        result_type[0] = '\0';
    }
    
    /* Extract result variable */
    int j = 0;
    while (var_start < eq && *var_start != ' ' && *var_start != '\t' && j < 63) {
        result_var[j++] = *var_start++;
    }
    result_var[j] = '\0';
    
    /* Trim whitespace */
    char* var_trim = result_var;
    while (*var_trim == ' ' || *var_trim == '\t') var_trim++;
    size_t var_len = strlen(var_trim);
    while (var_len > 0 && (var_trim[var_len-1] == ' ' || var_trim[var_len-1] == '\t')) {
        var_trim[--var_len] = '\0';
    }
    
    /* Extract object and method call (after =) */
    const char* rhs = eq + 1;
    while (*rhs == ' ' || *rhs == '\t') rhs++;
    
    /* Extract object name (before .) */
    const char* dot = strchr(rhs, '.');
    if (!dot) return;
    
    j = 0;
    const char* obj_start = rhs;
    while (obj_start < dot && *obj_start != ' ' && *obj_start != '\t' && j < 63) {
        obj_name[j++] = *obj_start++;
    }
    obj_name[j] = '\0';
    
    /* Trim whitespace */
    char* obj_trim = obj_name;
    while (*obj_trim == ' ' || *obj_trim == '\t') obj_trim++;
    size_t obj_len = strlen(obj_trim);
    while (obj_len > 0 && (obj_trim[obj_len-1] == ' ' || obj_trim[obj_len-1] == '\t')) {
        obj_trim[--obj_len] = '\0';
    }
    
    /* Extract method call (after .) */
    const char* method_start = dot + 1;
    strncpy(method_call, method_start, sizeof(method_call) - 1);
    method_call[sizeof(method_call) - 1] = '\0';
    
    /* Check for array length method call: arr.len() */
    if (strstr(method_call, "len()") || strstr(method_call, "length()")) {
        /* Output: type result = HustVec_i32_len(&arr); */
        translator_write_indent(translator);
        if (strlen(result_type) > 0) {
            fprintf(translator->output, "%s %s = HustVec_i32_len(&%s);\n", result_type, var_trim, obj_trim);
        } else {
            fprintf(translator->output, "%s = HustVec_i32_len(&%s);\n", var_trim, obj_trim);
        }
        return;
    }
    
    /* Convert method call to C function call with class name prefix */
    char c_call[512] = {0};
    
    /* Extract method name and args */
    char method_name[64] = {0};
    char args[256] = {0};
    int idx = 0, m = 0;
    while (method_call[idx] && method_call[idx] != '(' && m < 63) {
        method_name[m++] = method_call[idx++];
    }
    method_name[m] = '\0';
    
    /* Skip ( */
    if (method_call[idx] == '(') idx++;
    
    /* Extract args */
    m = 0;
    while (method_call[idx] && method_call[idx] != ')' && m < 255) {
        args[m++] = method_call[idx++];
    }
    args[m] = '\0';
    
    /* Trim whitespace from args */
    char* args_trim = args;
    while (*args_trim == ' ' || *args_trim == '\t') args_trim++;
    size_t args_len = strlen(args_trim);
    while (args_len > 0 && (args_trim[args_len-1] == ' ' || args_trim[args_len-1] == '\t')) {
        args_trim[--args_len] = '\0';
    }
    
    /* Capitalize first letter of object name to get class name */
    char class_name[64] = {0};
    strncpy(class_name, obj_trim, sizeof(class_name) - 1);
    if (class_name[0] >= 'a' && class_name[0] <= 'z') {
        class_name[0] = class_name[0] - 'a' + 'A';
    }
    
    /* Output: ClassName_method(&obj, args) */
    if (strlen(args_trim) > 0) {
        snprintf(c_call, sizeof(c_call), "%s_%s(&%s, %s)", class_name, method_name, obj_trim, args_trim);
    } else {
        snprintf(c_call, sizeof(c_call), "%s_%s(&%s)", class_name, method_name, obj_trim);
    }
    
    /* Output assignment */
    translator_write_indent(translator);
    if (strlen(result_type) > 0) {
        /* Declaration with type: int32_t result = Type_method(obj, args); */
        fprintf(translator->output, "%s %s = %s;\n", result_type, var_trim, c_call);
    } else {
        /* Just assignment: result = Type_method(obj, args); */
        fprintf(translator->output, "%s = %s;\n", var_trim, c_call);
    }
}

/* Helper: Check if line contains standalone method call (no assignment) */
static bool translator_is_dynamic_pop_call(Translator* translator, const char* line) {
    if (!translator || !line) return false;
    
    const char* pop = strstr(line, ".pop");
    if (!pop) return false;
    
    const char* q = pop + 4;
    while (*q == ' ' || *q == '\t') q++;
    if (*q != '(') return false;
    q++;
    while (*q == ' ' || *q == '\t') q++;
    if (*q != ')') return false;
    
    char obj[256] = {0};
    int n = 0;
    const char* s = line;
    while (*s == ' ' || *s == '\t') s++;
    while (s < pop && *s != ' ' && *s != '\t' && n < (int)sizeof(obj) - 1) {
        obj[n++] = *s++;
    }
    obj[n] = '\0';
    
    const ArrayInfo* info = NULL;
    int remaining = 0;
    return translator_resolve_array_expr(translator, obj, &info, &remaining) && remaining > 0;
}

static void translator_translate_dynamic_pop(Translator* translator, const char* line) {
    if (!translator || !line) return;
    
    const char* pop = strstr(line, ".pop");
    if (!pop) return;
    
    char obj[256] = {0};
    int n = 0;
    const char* s = line;
    while (*s == ' ' || *s == '\t') s++;
    while (s < pop && *s != ' ' && *s != '\t' && n < (int)sizeof(obj) - 1) {
        obj[n++] = *s++;
    }
    obj[n] = '\0';
    
    const ArrayInfo* info = NULL;
    int remaining = 0;
    if (!translator_resolve_array_expr(translator, obj, &info, &remaining) || remaining <= 0) {
        return;
    }
    
    char vec_type[128] = {0};
    translator_make_vec_type(info->elem_type, remaining, vec_type, sizeof(vec_type));
    
    translator_write_indent(translator);
    fprintf(translator->output, "%s_pop(&%s);\n", vec_type, obj);
}

static bool translator_is_replaceit_call(const char* line) {
    return line && strstr(line, ".replaceit(") != NULL;
}

static void translator_translate_replaceit(Translator* translator, const char* line) {
    if (!translator || !line) return;
    
    const char* call = strstr(line, ".replaceit(");
    if (!call) return;
    
    char obj[64] = {0};
    int n = 0;
    const char* s = line;
    while (*s == ' ' || *s == '\t') s++;
    while (s < call && *s != ' ' && *s != '\t' && n < 63) {
        obj[n++] = *s++;
    }
    obj[n] = '\0';
    
    const char* args = call + 11; /* skip ".replaceit(" */
    char idx[64] = {0};
    char val[128] = {0};
    int k = 0;
    while (*args && *args != ',' && k < 63) idx[k++] = *args++;
    idx[k] = '\0';
    if (*args == ',') args++;
    k = 0;
    while (*args && *args != ')' && k < 127) val[k++] = *args++;
    val[k] = '\0';
    
    char* is = idx;
    while (*is == ' ' || *is == '\t') is++;
    char* ie = is + strlen(is);
    while (ie > is && (ie[-1] == ' ' || ie[-1] == '\t')) *--ie = '\0';
    char* vs = val;
    while (*vs == ' ' || *vs == '\t') vs++;
    char* ve = vs + strlen(vs);
    while (ve > vs && (ve[-1] == ' ' || ve[-1] == '\t')) *--ve = '\0';
    
    const ArrayInfo* info = translator_find_array(translator, obj, strlen(obj));
    translator_write_indent(translator);
    if (info && info->is_dynamic) {
        fprintf(translator->output, "%s.data[%s] = %s;\n", obj, is, vs);
    } else {
        fprintf(translator->output, "%s[%s] = %s;\n", obj, is, vs);
    }
}

static bool translator_is_standalone_method_call(const char* line) {
    if (!line) return false;
    
    /* Look for pattern: obj.method(args); (no assignment) */
    if (strchr(line, '=')) return false;  /* Has assignment */
    
    /* Check for obj.method( pattern outside strings/float literals */
    const char* dot = translator_find_method_dot(line);
    if (!dot) return false;
    
    const char* paren = strchr(dot, '(');
    if (!paren) return false;
    
    /* Check if it ends with ); */
    size_t len = strlen(line);
    if (len >= 2 && line[len-2] == ')' && line[len-1] == ';') {
        return true;
    }
    
    return false;
}

/* Helper: Check if line is an import/use statement */
static bool translator_is_import_statement(const char* line) {
    if (!line) return false;
    
    /* Skip leading whitespace */
    while (*line == ' ' || *line == '\t') line++;
    
    /* Check for "import " or "use " */
    if (strncmp(line, "import ", 7) == 0) return true;
    if (strncmp(line, "use ", 4) == 0) return true;
    
    return false;
}

/* Helper: Translate import/use statement to #include */
static void translator_translate_import(Translator* translator, const char* line) {
    if (!translator || !line) return;
    
    /* Skip leading whitespace */
    while (*line == ' ' || *line == '\t') line++;
    
    /* Skip "import " or "use " */
    const char* p = line;
    if (strncmp(p, "import ", 7) == 0) {
        p += 7;
    } else if (strncmp(p, "use ", 4) == 0) {
        p += 4;
    }
    
    while (*p == ' ' || *p == '\t') p++;
    
    /* Extract module name (may contain :: for submodules) */
    char module_name[128] = {0};
    int j = 0;
    while (*p && *p != ';' && *p != ' ' && *p != '\t' && j < 127) {
        /* Convert :: to _ for C compatibility */
        if (*p == ':' && *(p+1) == ':') {
            module_name[j++] = '_';
            p += 2;
        } else {
            module_name[j++] = *p++;
        }
    }
    module_name[j] = '\0';
    
    /* C dialect system modules: import before use. */
    if (strncmp(module_name, "C.", 2) == 0) {
        if (strcmp(module_name, "C.stdio.*") == 0) {
            fprintf(translator->output, "#include <stdio.h>\n");
            return;
        }
        if (strcmp(module_name, "C.stdlib.*") == 0) {
            fprintf(translator->output, "#include <stdlib.h>\n");
            return;
        }
        if (strcmp(module_name, "C.string.*") == 0) {
            fprintf(translator->output, "#include <string.h>\n");
            return;
        }
        if (strcmp(module_name, "C.math.*") == 0) {
            fprintf(translator->output, "#include <math.h>\n");
            return;
        }
        if (strcmp(module_name, "C.stdio") == 0 ||
            strcmp(module_name, "C.stdlib") == 0 ||
            strcmp(module_name, "C.string") == 0 ||
            strcmp(module_name, "C.math") == 0) {
            fprintf(stderr, "Error: C system modules require a wildcard import, e.g. `use C.stdio.*;`\n");
            translator->error_count++;
            return;
        }
        fprintf(stderr, "Error: unknown C system module `%s`.\n", module_name);
        translator->error_count++;
        return;
    }
    
    /* Mixed cores are not allowed. */
    if (strncmp(module_name, "RUST.", 5) == 0) {
        fprintf(stderr, "Error: `RUST.*` is a Rust-dialect module and is not available in the C core.\n");
        translator->error_count++;
        return;
    }
    if (strncmp(module_name, "HUST.", 5) == 0) {
        fprintf(stderr, "Error: `HUST.*` is not available yet.\n");
        translator->error_count++;
        return;
    }
    
    /* User module: code is concatenated in project mode, so no #include. */
    char base_module[64] = {0};
    size_t bm = 0;
    for (const char* q = module_name; *q && *q != '.' && bm < sizeof(base_module) - 1; q++) {
        base_module[bm++] = *q;
    }
    base_module[bm] = '\0';
    translator_register_module(translator, base_module);
    
    /* Alias import: use module as alias; */
    const char* as_pos = strstr(line, " as ");
    if (as_pos) {
        char alias[64] = {0};
        size_t an = 0;
        const char* ap = as_pos + 4;
        while (*ap == ' ' || *ap == '\t') ap++;
        while (*ap && *ap != ';' && *ap != ' ' && *ap != '\t' && an < sizeof(alias) - 1) {
            alias[an++] = *ap++;
        }
        alias[an] = '\0';
        if (alias[0]) translator_register_module(translator, alias);
    }
}

/* Helper: Translate standalone method call */
static void translator_translate_standalone_method_call(Translator* translator, const char* line) {
    if (!translator || !line) return;
    
    /* Extract object and method call */
    char obj_name[64] = {0};
    char method_call[256] = {0};
    
    /* Skip leading whitespace */
    const char* p = line;
    while (*p == ' ' || *p == '\t') p++;
    
    /* Extract object name (before .) */
    const char* dot = strchr(p, '.');
    if (!dot) return;
    
    int j = 0;
    const char* obj_start = p;
    while (obj_start < dot && *obj_start != ' ' && *obj_start != '\t' && j < 63) {
        obj_name[j++] = *obj_start++;
    }
    obj_name[j] = '\0';
    
    /* Trim whitespace */
    char* obj_trim = obj_name;
    while (*obj_trim == ' ' || *obj_trim == '\t') obj_trim++;
    size_t obj_len = strlen(obj_trim);
    while (obj_len > 0 && (obj_trim[obj_len-1] == ' ' || obj_trim[obj_len-1] == '\t')) {
        obj_trim[--obj_len] = '\0';
    }
    
    /* Extract method call (after .) */
    const char* method_start = dot + 1;
    strncpy(method_call, method_start, sizeof(method_call) - 1);
    method_call[sizeof(method_call) - 1] = '\0';
    
    /* Remove trailing ; if present */
    size_t method_len = strlen(method_call);
    if (method_len > 0 && method_call[method_len-1] == ';') {
        method_call[method_len-1] = '\0';
    }
    
    /* Convert method call to C function call */
    char c_call[512] = {0};
    
    /* Check for array push method call */
    if (strstr(method_call, "push(")) {
        /* Extract args from push(value) */
        const char* paren = strchr(method_call, '(');
        if (paren) {
            char args[256] = {0};
            int k = 0;
            paren++; /* Skip ( */
            while (*paren && *paren != ')' && k < 255) {
                args[k++] = *paren++;
            }
            args[k] = '\0';
            
            /* Trim whitespace */
            char* args_trim = args;
            while (*args_trim == ' ' || *args_trim == '\t') args_trim++;
            size_t args_len = strlen(args_trim);
            while (args_len > 0 && (args_trim[args_len-1] == ' ' || args_trim[args_len-1] == '\t')) {
                args_trim[--args_len] = '\0';
            }
            
            /* Output: HustVec_i32_push(&arr, value); */
            snprintf(c_call, sizeof(c_call), "HustVec_i32_push(&%s, %s)", obj_trim, args_trim);
        }
    } else {
        /* Check if object has vtable (interface dispatch) */
        /* For now, use ClassName_method(obj, args) format */
        /* TODO: Track variable types to determine if vtable dispatch is needed */
        
        /* Extract method name and args */
        char method_name[64] = {0};
        char args[256] = {0};
        int i = 0, j = 0;
        while (method_call[i] && method_call[i] != '(' && j < 63) {
            method_name[j++] = method_call[i++];
        }
        method_name[j] = '\0';
        
        /* Skip ( */
        if (method_call[i] == '(') i++;
        
        /* Extract args */
        j = 0;
        while (method_call[i] && method_call[i] != ')' && j < 255) {
            args[j++] = method_call[i++];
        }
        args[j] = '\0';
        
        /* Trim whitespace from args */
        char* args_trim = args;
        while (*args_trim == ' ' || *args_trim == '\t') args_trim++;
        size_t args_len = strlen(args_trim);
        while (args_len > 0 && (args_trim[args_len-1] == ' ' || args_trim[args_len-1] == '\t')) {
            args_trim[--args_len] = '\0';
        }
        
        /* Capitalize first letter of object name to get class name */
        char class_name[64] = {0};
        strncpy(class_name, obj_trim, sizeof(class_name) - 1);
        if (class_name[0] >= 'a' && class_name[0] <= 'z') {
            class_name[0] = class_name[0] - 'a' + 'A';
        }
        
        /* Output: ClassName_method(&obj, args) */
        if (strlen(args_trim) > 0) {
            snprintf(c_call, sizeof(c_call), "%s_%s(&%s, %s)", class_name, method_name, obj_trim, args_trim);
        } else {
            snprintf(c_call, sizeof(c_call), "%s_%s(&%s)", class_name, method_name, obj_trim);
        }
    }
    
    /* Output function call */
    translator_write_indent(translator);
    fprintf(translator->output, "%s;\n", c_call);
}

/* Translate statement */
/* Translate class-typed declarations and class arrays. */
static bool translator_try_translate_class_decl(Translator* translator, const char* line) {
    if (!translator || !line) return false;
    
    const char* p = line;
    while (*p == ' ' || *p == '\t') p++;
    
    char cls[64] = {0};
    size_t cn = 0;
    while ((isalnum((unsigned char)*p) || *p == '_') && cn < sizeof(cls) - 1) {
        cls[cn++] = *p++;
    }
    cls[cn] = '\0';
    if (!translator_is_known_class(translator, cls, cn)) return false;
    
    while (*p == ' ' || *p == '\t') p++;
    
    if (*p == '[') {
        const char* close = strchr(p, ']');
        if (!close) return false;
        p = close + 1;
        while (*p == ' ' || *p == '\t') p++;
        
        char var[64] = {0};
        size_t vn = 0;
        while ((isalnum((unsigned char)*p) || *p == '_') && vn < sizeof(var) - 1) {
            var[vn++] = *p++;
        }
        var[vn] = '\0';
        if (!var[0]) return false;
        
        char vec_type[128] = {0};
        translator_make_vec_type(cls, 1, vec_type, sizeof(vec_type));
        translator_write_indent(translator);
        fprintf(translator->output, "%s %s = %s_new();\n",
                vec_type, var, vec_type);
        translator_register_array(translator, var, cls, 1, true);
        return true;
    }
    
    char var[64] = {0};
    size_t vn = 0;
    while ((isalnum((unsigned char)*p) || *p == '_') && vn < sizeof(var) - 1) {
        var[vn++] = *p++;
    }
    var[vn] = '\0';
    if (!var[0]) return false;
    
    while (*p == ' ' || *p == '\t') p++;
    
    /* Function definition with a class return type: let the function path handle it. */
    if (*p == '(') return false;
    
    if (*p != '=') {
        translator_write_indent(translator);
        fprintf(translator->output, "%s %s;\n", cls, var);
        translator_register_object(translator, var, cls);
        return true;
    }
    p++;
    while (*p == ' ' || *p == '\t') p++;
    
    char expr[256] = {0};
    strncpy(expr, p, sizeof(expr) - 1);
    size_t elen = strlen(expr);
    while (elen > 0 && (expr[elen - 1] == ';' || expr[elen - 1] == ' ' ||
                        expr[elen - 1] == '\t')) {
        expr[--elen] = '\0';
    }
    
    char* mv = strstr(expr, ".moveit()");
    if (mv) {
        memmove(mv, mv + 9, strlen(mv + 9) + 1);
    }
    
    char final_expr[320] = {0};
    if (strncmp(expr, "new ", 4) == 0) {
        char new_cls[64] = {0};
        const char* q = expr + 4;
        size_t n = 0;
        while ((isalnum((unsigned char)*q) || *q == '_') && n < sizeof(new_cls) - 1) {
            new_cls[n++] = *q++;
        }
        new_cls[n] = '\0';
        while (*q == ' ' || *q == '\t') q++;
        const char* args = "";
        char arg_buf[256] = {0};
        if (*q == '(') {
            const char* close = strrchr(q, ')');
            if (close) {
                size_t alen = (size_t)(close - (q + 1));
                if (alen >= sizeof(arg_buf)) alen = sizeof(arg_buf) - 1;
                memcpy(arg_buf, q + 1, alen);
                arg_buf[alen] = '\0';
                args = arg_buf;
            }
        }
        snprintf(final_expr, sizeof(final_expr), "%s_new(%s)", new_cls, args);
    } else {
        strncpy(final_expr, expr, sizeof(final_expr) - 1);
    }
    
    char enum_final[320] = {0};
    if (translator_rewrite_enum_members(translator, final_expr, enum_final,
                                        sizeof(enum_final))) {
        strncpy(final_expr, enum_final, sizeof(final_expr) - 1);
        final_expr[sizeof(final_expr) - 1] = '\0';
    }
    
    if (translator_class_has_deep_fields(translator, cls) &&
        !translator_expr_is_no_clone(final_expr, cls)) {
        char wrapped[512] = {0};
        snprintf(wrapped, sizeof(wrapped), "%s_clone(%s)", cls, final_expr);
        strncpy(final_expr, wrapped, sizeof(final_expr) - 1);
        final_expr[sizeof(final_expr) - 1] = '\0';
    }

    translator_write_indent(translator);
    fprintf(translator->output, "%s %s = %s;\n", cls, var, final_expr);
    translator_register_object(translator, var, cls);
    return true;
}

/* Interface variable declarations and assignments. */
static bool translator_try_translate_interface_decl(Translator* translator, const char* line) {
    if (!translator || !line) return false;
    
    const char* p = line;
    while (*p == ' ' || *p == '\t') p++;
    
    char iface[64] = {0};
    size_t in = 0;
    while ((isalnum((unsigned char)*p) || *p == '_') && in < sizeof(iface) - 1) {
        iface[in++] = *p++;
    }
    iface[in] = '\0';
    if (!translator_find_interface(translator, iface, in)) return false;
    
    while (*p == ' ' || *p == '\t') p++;
    if (*p != '(') return false;
    int depth = 0;
    while (*p) {
        if (*p == '(') depth++;
        else if (*p == ')') {
            depth--;
            if (depth == 0) { p++; break; }
        }
        p++;
    }
    while (*p == ' ' || *p == '\t') p++;
    
    char handle[128] = {0};
    snprintf(handle, sizeof(handle), "%s_Handle", iface);
    
    if (*p == '[') {
        p++;
        if (*p == ']') p++;
        while (*p == ' ' || *p == '\t') p++;
        char var[64] = {0};
        size_t vn = 0;
        while ((isalnum((unsigned char)*p) || *p == '_') && vn < sizeof(var) - 1) {
            var[vn++] = *p++;
        }
        var[vn] = '\0';
        if (!var[0]) return false;
        
        char vec_type[128] = {0};
        translator_make_vec_type(handle, 1, vec_type, sizeof(vec_type));
        translator_write_indent(translator);
        fprintf(translator->output, "%s %s = %s_new();\n", vec_type, var, vec_type);
        translator_register_array(translator, var, handle, 1, true);
        return true;
    }
    
    char var[64] = {0};
    size_t vn = 0;
    while ((isalnum((unsigned char)*p) || *p == '_') && vn < sizeof(var) - 1) {
        var[vn++] = *p++;
    }
    var[vn] = '\0';
    if (!var[0]) return false;
    
    while (*p == ' ' || *p == '\t') p++;
    
    /* Interface-returning function definition: let the function path handle it. */
    if (*p == '(') return false;
    
    if (*p == '=') {
        p++;
        while (*p == ' ' || *p == '\t') p++;
        char expr[256] = {0};
        strncpy(expr, p, sizeof(expr) - 1);
        size_t elen = strlen(expr);
        while (elen > 0 && (expr[elen - 1] == ';' || expr[elen - 1] == ' ' ||
                            expr[elen - 1] == '\t')) {
            expr[--elen] = '\0';
        }
        
        char final_expr[320] = {0};
        if (strncmp(expr, "new ", 4) == 0) {
            const char* q = expr + 4;
            char cls[64] = {0};
            size_t cn = 0;
            while ((isalnum((unsigned char)*q) || *q == '_') && cn < sizeof(cls) - 1) {
                cls[cn++] = *q++;
            }
            cls[cn] = '\0';
            const char* cif = translator_class_interface(translator, cls, cn);
            if (cif) {
                snprintf(final_expr, sizeof(final_expr), "%s_as_%s()", cls, cif);
            } else {
                strncpy(final_expr, expr, sizeof(final_expr) - 1);
            }
        } else {
            strncpy(final_expr, expr, sizeof(final_expr) - 1);
        }
        
        translator_write_indent(translator);
        fprintf(translator->output, "%s %s = %s;\n", handle, var, final_expr);
    } else {
        translator_write_indent(translator);
        fprintf(translator->output, "%s %s;\n", handle, var);
    }
    translator_register_iface_var(translator, var, iface);
    return true;
}

static bool translator_try_translate_interface_assign(Translator* translator, const char* line) {
    if (!translator || !line) return false;
    
    const char* p = line;
    while (*p == ' ' || *p == '\t') p++;
    char var[64] = {0};
    size_t vn = 0;
    while ((isalnum((unsigned char)*p) || *p == '_') && vn < sizeof(var) - 1) {
        var[vn++] = *p++;
    }
    var[vn] = '\0';
    if (!var[0]) return false;
    
    const char* iface = translator_find_iface_var(translator, var, vn);
    if (!iface) return false;
    
    while (*p == ' ' || *p == '\t') p++;
    if (*p != '=') return false;
    p++;
    while (*p == ' ' || *p == '\t') p++;
    
    char expr[256] = {0};
    strncpy(expr, p, sizeof(expr) - 1);
    size_t elen = strlen(expr);
    while (elen > 0 && (expr[elen - 1] == ';' || expr[elen - 1] == ' ' ||
                        expr[elen - 1] == '\t')) {
        expr[--elen] = '\0';
    }
    
    char final_expr[320] = {0};
    if (strncmp(expr, "new ", 4) == 0) {
        const char* q = expr + 4;
        char cls[64] = {0};
        size_t cn = 0;
        while ((isalnum((unsigned char)*q) || *q == '_') && cn < sizeof(cls) - 1) {
            cls[cn++] = *q++;
        }
        cls[cn] = '\0';
        const char* cif = translator_class_interface(translator, cls, cn);
        if (cif && strcmp(cif, iface) == 0) {
            snprintf(final_expr, sizeof(final_expr), "%s_as_%s()", cls, cif);
        } else {
            strncpy(final_expr, expr, sizeof(final_expr) - 1);
        }
    } else {
        strncpy(final_expr, expr, sizeof(final_expr) - 1);
    }
    
    translator_write_indent(translator);
    fprintf(translator->output, "%s = %s;\n", var, final_expr);
    return true;
}

/* Rewrite new Class(...) used in interface contexts. */
static bool translator_rewrite_interface_new(Translator* translator, const char* text,
                                             char* out, size_t out_size) {
    if (!translator || !text || !out || out_size == 0) return false;
    
    size_t o = 0;
    bool changed = false;
    const char* p = text;
    while (*p && o + 1 < out_size) {
        if (*p == '"') {
            out[o++] = *p++;
            while (*p && o + 1 < out_size) {
                if (*p == '\\' && p[1]) {
                    out[o++] = *p++;
                    if (o + 1 < out_size) out[o++] = *p++;
                } else if (*p == '"') {
                    out[o++] = *p++;
                    break;
                } else {
                    out[o++] = *p++;
                }
            }
            continue;
        }
        if (strncmp(p, "new ", 4) == 0 && (p == text || !(isalnum((unsigned char)p[-1]) || p[-1] == '_'))) {
            const char* q = p + 4;
            char cls[64] = {0};
            size_t cn = 0;
            while ((isalnum((unsigned char)*q) || *q == '_') && cn < sizeof(cls) - 1) {
                cls[cn++] = *q++;
            }
            cls[cn] = '\0';
            const char* cif = translator_class_interface(translator, cls, cn);
            if (cif && *q == '(') {
                const char* close = q + 1;
                int depth = 1;
                while (*close && depth > 0) {
                    if (*close == '(') depth++;
                    else if (*close == ')') depth--;
                    close++;
                }
                o += (size_t)snprintf(out + o, out_size - o, "%s_as_%s()", cls, cif);
                changed = true;
                p = close;
                continue;
            }
        }
        out[o++] = *p++;
    }
    out[o] = '\0';
    return changed;
}

/* Rewrite interface method calls. */
static bool translator_rewrite_interface_calls(Translator* translator, const char* text,
                                               char* out, size_t out_size) {
    if (!translator || !text || !out || out_size == 0) return false;
    
    size_t o = 0;
    bool changed = false;
    const char* p = text;
    while (*p && o + 1 < out_size) {
        if (*p == '"') {
            out[o++] = *p++;
            while (*p && o + 1 < out_size) {
                if (*p == '\\' && p[1]) {
                    out[o++] = *p++;
                    if (o + 1 < out_size) out[o++] = *p++;
                } else if (*p == '"') {
                    out[o++] = *p++;
                    break;
                } else {
                    out[o++] = *p++;
                }
            }
            continue;
        }
        
        if (isalpha((unsigned char)*p) || *p == '_') {
            char name[64] = {0};
            size_t n = 0;
            while ((isalnum((unsigned char)*p) || *p == '_') && n < sizeof(name) - 1) {
                name[n++] = *p++;
            }
            name[n] = '\0';
            
            const char* q = p;
            char object[192] = {0};
            strncpy(object, name, sizeof(object) - 1);
            
            /* Interface array element: name.data[i] */
            if (strncmp(q, ".data[", 6) == 0) {
                const char* close = strchr(q + 6, ']');
                if (close) {
                    size_t add = (size_t)(close - q + 1);
                    if (strlen(object) + add < sizeof(object)) {
                        strncat(object, q, add);
                    }
                    q = close + 1;
                }
            }
            
            const char* iface = translator_find_iface_var(translator, name, n);
            if (!iface && strstr(object, ".data[")) {
                const ArrayInfo* ai = translator_find_array(translator, name, n);
                if (ai && strstr(ai->elem_type, "_Handle")) {
                    iface = ai->elem_type;
                }
            }
            
            if (iface && *q == '.') {
                const char* m = q + 1;
                char method[64] = {0};
                size_t mn = 0;
                while ((isalnum((unsigned char)*m) || *m == '_') && mn < sizeof(method) - 1) {
                    method[mn++] = *m++;
                }
                method[mn] = '\0';
                const char* r = m;
                while (*r == ' ' || *r == '\t') r++;
                
                bool reserved = (strcmp(method, "len") == 0 ||
                                 strcmp(method, "push") == 0 ||
                                 strcmp(method, "pop") == 0 ||
                                 strcmp(method, "replaceit") == 0);
                if (!reserved && *r == '(') {
                    char iface_name[64] = {0};
                    strncpy(iface_name, iface, sizeof(iface_name) - 1);
                    char* underscore = strstr(iface_name, "_Handle");
                    if (underscore) *underscore = '\0';
                    InterfaceInfo* info = translator_find_interface(translator, iface_name, strlen(iface_name));
                    bool has_ret = true;
                    if (info) {
                        for (int mi = 0; mi < info->method_count; mi++) {
                            if (strcmp(info->methods[mi].name, method) == 0) {
                                has_ret = info->methods[mi].has_return;
                                break;
                            }
                        }
                    }
                    const char* close = r + 1;
                    int depth = 1;
                    while (*close && depth > 0) {
                        if (*close == '(') depth++;
                        else if (*close == ')') depth--;
                        close++;
                    }
                    size_t args_len = (size_t)((close - 1) - (r + 1));
                    if (has_ret) {
                        if (args_len > 0) {
                            o += (size_t)snprintf(out + o, out_size - o,
                                                  "((int32_t)%s.vtable->%s(%s.self, %.*s))",
                                                  object, method, object,
                                                  (int)args_len, r + 1);
                        } else {
                            o += (size_t)snprintf(out + o, out_size - o,
                                                  "((int32_t)%s.vtable->%s(%s.self))",
                                                  object, method, object);
                        }
                    } else {
                        if (args_len > 0) {
                            o += (size_t)snprintf(out + o, out_size - o,
                                                  "%s.vtable->%s(%s.self, %.*s)",
                                                  object, method, object,
                                                  (int)args_len, r + 1);
                        } else {
                            o += (size_t)snprintf(out + o, out_size - o,
                                                  "%s.vtable->%s(%s.self)",
                                                  object, method, object);
                        }
                    }
                    changed = true;
                    p = close;
                    continue;
                }
            }
            
            o += (size_t)snprintf(out + o, out_size - o, "%s", name);
            continue;
        }
        out[o++] = *p++;
    }
    out[o] = '\0';
    return changed;
}

/* Rewrite Outer.Inner to Outer_Inner for flattened nested classes. */
static bool translator_rewrite_nested_types(Translator* translator, const char* text,
                                            char* out, size_t out_size) {
    if (!translator || !text || !out || out_size == 0) return false;
    size_t o = 0;
    bool changed = false;
    const char* p = text;
    while (*p && o + 1 < out_size) {
        if (*p == '"') {
            out[o++] = *p++;
            while (*p && o + 1 < out_size) {
                if (*p == '\\' && p[1]) {
                    out[o++] = *p++;
                    if (o + 1 < out_size) out[o++] = *p++;
                } else if (*p == '"') {
                    out[o++] = *p++;
                    break;
                } else {
                    out[o++] = *p++;
                }
            }
            continue;
        }
        if (isalpha((unsigned char)*p) || *p == '_') {
            char outer[64] = {0};
            size_t on = 0;
            while ((isalnum((unsigned char)*p) || *p == '_') && on < sizeof(outer) - 1) {
                outer[on++] = *p++;
            }
            outer[on] = '\0';
            if (*p == '.') {
                const char* q = p + 1;
                char inner[64] = {0};
                size_t inn = 0;
                while ((isalnum((unsigned char)*q) || *q == '_') && inn < sizeof(inner) - 1) {
                    inner[inn++] = *q++;
                }
                inner[inn] = '\0';
                char flat[128] = {0};
                snprintf(flat, sizeof(flat), "%s_%s", outer, inner);
                if (inn > 0 && translator_is_known_class(translator, flat, strlen(flat))) {
                    o += (size_t)snprintf(out + o, out_size - o, "%s", flat);
                    changed = true;
                    p = q;
                    continue;
                }
            }
            o += (size_t)snprintf(out + o, out_size - o, "%s", outer);
            continue;
        }
        out[o++] = *p++;
    }
    out[o] = '\0';
    return changed;
}

void translator_translate_statement(Translator* translator, ASTNode* node) {
    if (!translator || !node || !node->value) return;
    
    const char* line = node->value;
    
    /* Skip leading whitespace */
    while (*line == ' ' || *line == '\t') line++;
    
    /* `self` is deprecated in Hust; use `this`. */
    if (strncmp(line, "self", 4) == 0 &&
        (line[4] == '\0' || line[4] == ';' || line[4] == '.' ||
         line[4] == ' ' || line[4] == '\t')) {
        fprintf(stderr, "Error: `self` is deprecated in Hust; use `this` instead.\n");
        translator->error_count++;
        return;
    }
    
    /* Namespace declarations are metadata; C uses flattened global names. */
    if (strncmp(line, "namespace ", 10) == 0) {
        return;
    }
    
    /* A String declaration whose initializer has a method call is classified
     * as a statement, not a variable declaration. Register the name so later
     * `s == other` comparisons still use HustString_equals. */
    if (strncmp(line, "String ", 7) == 0) {
        const char* pn = line + 7;
        while (*pn == ' ' || *pn == '\t') pn++;
        char sname[64] = {0};
        size_t sn = 0;
        while ((isalnum((unsigned char)*pn) || *pn == '_') && sn < sizeof(sname) - 1) {
            sname[sn++] = *pn++;
        }
        if (sn > 0) translator_register_string(translator, sname);
    }

    /* pass is a no-op statement. */
    if (strncmp(line, "pass", 4) == 0 &&
        (line[4] == '\0' || line[4] == ';' || line[4] == ' ' || line[4] == '\t')) {
        translator_write_indent(translator);
        fprintf(translator->output, ";\n");
        return;
    }
    
    /* Rust-dialect macros are not available in the C core. */
    if (strstr(line, "println!") || strstr(line, "print!") || strstr(line, "format!")) {
        fprintf(stderr, "Error: Rust-dialect macro is not available in the C core: %s\n", line);
        translator->error_count++;
        return;
    }
    
    /* Normalize casts, array accesses and .len() by declared type. */
    char stmt_buf[2048] = {0};
    strncpy(stmt_buf, line, sizeof(stmt_buf) - 1);
    translator_convert_type_casts(stmt_buf, sizeof(stmt_buf));
    
    char typed_buf[2048] = {0};
    translator_rewrite_type_tokens(stmt_buf, typed_buf, sizeof(typed_buf));
    strncpy(stmt_buf, typed_buf, sizeof(stmt_buf) - 1);
    
    char rewritten_line[2048] = {0};
    translator_rewrite_array_accesses(translator, stmt_buf, rewritten_line,
                                      sizeof(rewritten_line));
    strncpy(stmt_buf, rewritten_line, sizeof(stmt_buf) - 1);
    
    char rewritten_len[2048] = {0};
    if (translator_rewrite_len_calls(translator, stmt_buf, rewritten_len,
                                     sizeof(rewritten_len))) {
        strncpy(stmt_buf, rewritten_len, sizeof(stmt_buf) - 1);
    }
    
    char rewritten_cmp[2048] = {0};
    if (translator_rewrite_string_comparisons(translator, stmt_buf, rewritten_cmp,
                                              sizeof(rewritten_cmp))) {
        strncpy(stmt_buf, rewritten_cmp, sizeof(stmt_buf) - 1);
    }
    
    char rewritten_obj[2048] = {0};
    if (translator_rewrite_object_method_calls(translator, stmt_buf, rewritten_obj,
                                               sizeof(rewritten_obj))) {
        strncpy(stmt_buf, rewritten_obj, sizeof(stmt_buf) - 1);
    }
    
    char rewritten_fields[2048] = {0};
    if (translator_rewrite_class_field_ops(translator, NULL, stmt_buf, rewritten_fields,
                                           sizeof(rewritten_fields))) {
        strncpy(stmt_buf, rewritten_fields, sizeof(stmt_buf) - 1);
    }

    char rewritten_class_cmp[2048] = {0};
    if (translator_rewrite_class_string_comparisons(translator, NULL, stmt_buf,
                                                    rewritten_class_cmp,
                                                    sizeof(rewritten_class_cmp))) {
        strncpy(stmt_buf, rewritten_class_cmp, sizeof(stmt_buf) - 1);
    }

    char rewritten_str_assign[2048] = {0};
    if (translator_rewrite_class_string_assign(translator, NULL, stmt_buf,
                                               rewritten_str_assign,
                                               sizeof(rewritten_str_assign))) {
        strncpy(stmt_buf, rewritten_str_assign, sizeof(stmt_buf) - 1);
    }

    char rewritten_enum[2048] = {0};
    if (translator_rewrite_enum_members(translator, stmt_buf, rewritten_enum,
                                        sizeof(rewritten_enum))) {
        strncpy(stmt_buf, rewritten_enum, sizeof(stmt_buf) - 1);
    }
    
    char rewritten_ifcall[2048] = {0};
    if (translator_rewrite_interface_calls(translator, stmt_buf, rewritten_ifcall,
                                           sizeof(rewritten_ifcall))) {
        strncpy(stmt_buf, rewritten_ifcall, sizeof(stmt_buf) - 1);
    }
    line = stmt_buf;
    
    char rewritten_nested[2048] = {0};
    if (translator_rewrite_nested_types(translator, stmt_buf, rewritten_nested,
                                        sizeof(rewritten_nested))) {
        strncpy(stmt_buf, rewritten_nested, sizeof(stmt_buf) - 1);
        line = stmt_buf;
    }
    
    char rewritten_module[2048] = {0};
    if (translator_rewrite_module_prefixes(translator, stmt_buf, rewritten_module,
                                           sizeof(rewritten_module))) {
        strncpy(stmt_buf, rewritten_module, sizeof(stmt_buf) - 1);
        line = stmt_buf;
    }
    
    if (translator->in_match_block && line[0] == '}') {
        translator->indent_level--;
        if (translator->indent_level < 0) translator->indent_level = 0;
        translator_write_indent(translator);
        fprintf(translator->output, "}\n");
        translator_write_indent(translator);
        fprintf(translator->output, "break;\n");
        translator->in_match_block = false;
        return;
    }
    
    if (translator_try_translate_interface_decl(translator, line)) return;
    if (translator_try_translate_interface_assign(translator, line)) return;
    if (translator_try_translate_class_decl(translator, line)) return;    
    if (translator_try_translate_deep_class_assign(translator, line)) return;
    if (strncmp(line, "return", 6) == 0 && translator->current_return_deep_class[0] != '\0') {
        const char* rexpr = line + 6;
        while (*rexpr == ' ' || *rexpr == '\t') rexpr++;
        char value[1024] = {0};
        strncpy(value, rexpr, sizeof(value) - 1);
        size_t vlen = strlen(value);
        while (vlen > 0 && (value[vlen - 1] == ';' || value[vlen - 1] == ' ' ||
                            value[vlen - 1] == '\t')) {
            value[--vlen] = '\0';
        }
        if (vlen > 0 && !translator_expr_is_no_clone(value, translator->current_return_deep_class)) {
            translator_write_indent(translator);
            fprintf(translator->output, "return %s_clone(%s);\n",
                    translator->current_return_deep_class, value);
            return;
        }
    }
    char rewritten_ifnew[2048] = {0};
    if (translator_rewrite_interface_new(translator, stmt_buf, rewritten_ifnew,
                                         sizeof(rewritten_ifnew))) {
        strncpy(stmt_buf, rewritten_ifnew, sizeof(stmt_buf) - 1);
        line = stmt_buf;
    }
    
    if (translator->in_array_return && strncmp(line, "return", 6) == 0) {
        const char* expr = line + 6;
        while (*expr == ' ' || *expr == '\t') expr++;
        char value[256] = {0};
        strncpy(value, expr, sizeof(value) - 1);
        size_t vlen = strlen(value);
        while (vlen > 0 && (value[vlen - 1] == ';' || value[vlen - 1] == ' ' ||
                            value[vlen - 1] == '\t')) {
            value[--vlen] = '\0';
        }
        if (vlen > 0) {
            translator_write_indent(translator);
            fprintf(translator->output, "memcpy(%s, %s, sizeof(%s));\n",
                    translator->array_return_out, value, value);
        }
        translator_write_indent(translator);
        fprintf(translator->output, "return;\n");
        return;
    }
    
    /* Returning an object: return new Class(args); */
    if (strncmp(line, "return new ", 11) == 0) {
        const char* q = line + 11;
        char cls[64] = {0};
        size_t n = 0;
        while ((isalnum((unsigned char)*q) || *q == '_') && n < sizeof(cls) - 1) {
            cls[n++] = *q++;
        }
        cls[n] = '\0';
        while (*q == ' ' || *q == '\t') q++;
        char args[256] = {0};
        if (*q == '(') {
            const char* close = strrchr(q, ')');
            if (close) {
                size_t alen = (size_t)(close - (q + 1));
                if (alen >= sizeof(args)) alen = sizeof(args) - 1;
                memcpy(args, q + 1, alen);
                args[alen] = '\0';
            }
        }
        translator_write_indent(translator);
        fprintf(translator->output, "return %s_new(%s);\n", cls, args);
        return;
    }
    
    /* String literals returned from functions use the HustString runtime. */
    if (strncmp(line, "return", 6) == 0) {
        const char* v = line + 6;
        while (*v == ' ' || *v == '\t') v++;
        if (*v == '"') {
            const char* end = v + 1;
            while (*end && *end != '"') {
                if (*end == '\\' && end[1]) end += 2;
                else end++;
            }
            size_t lit_len = (*end == '"') ? (size_t)(end - v + 1) : strlen(v);
            translator_write_indent(translator);
            fprintf(translator->output, "return HustString_new(%.*s);\n",
                    (int)lit_len, v);
            return;
        }
    }
    
    /* Check for enum definition */
    if (translator_is_enum_definition(line)) {
        translator_translate_enum(translator, node);
        return;
    }
    
    /* Check for import/use statement */
    if (translator_is_import_statement(line)) {
        translator_translate_import(translator, line);
        return;
    }
    
    /* Class-typed declarations and class arrays. */
    if (translator_try_translate_class_decl(translator, line)) {
        return;
    }
    
    /* Check for method call with assignment */
    if (translator_is_method_call_assignment(line)) {
        translator_translate_method_call_assignment(translator, line);
        return;
    }
    
    /* Check for dynamic array pop */
    if (translator_is_dynamic_pop_call(translator, line)) {
        translator_translate_dynamic_pop(translator, line);
        return;
    }
    
    /* Array push must run before the generic method-call path. */
    if (translator_is_array_push_call(line)) {
        translator_translate_array_push(translator, line);
        return;
    }
    
    if (translator_is_replaceit_call(line)) {
        translator_translate_replaceit(translator, line);
        return;
    }
    
    /* Check for standalone method call */
    if (translator_is_standalone_method_call(line)) {
        translator_translate_standalone_method_call(translator, line);
        return;
    }
    
    /* Check for string concatenation */
    if (translator_is_string_concat(line)) {
        translator_translate_string_concat(translator, line);
        return;
    }
    
    /* Check for string comparison */
    if (translator_is_string_comparison(line)) {
        translator_translate_string_comparison(translator, line);
        return;
    }
    
    /* Check for string method call */
    if (translator_is_string_method_call(line)) {
        translator_translate_string_method(translator, line);
        return;
    }
    
    /* Check for array length method call */
    if (translator_is_array_length_call(line)) {
        translator_translate_array_length(translator, line);
        return;
    }
    
    /* Check for string declaration */
    if (translator_is_string_declaration(line)) {
        translator_translate_string_decl(translator, line);
        return;
    }
    
    /* Check for array declaration */
    if (translator_is_array_declaration(line)) {
        translator_translate_array_decl(translator, line);
        return;
    }
    
    /* Check for 'new' expression */
    if (translator_is_new_expression(line)) {
        char class_name[64] = {0};
        if (translator_extract_new_class_name(line, class_name, sizeof(class_name))) {
            /* Extract constructor args from new ClassName(args) */
            char ctor_args[256] = {0};
            char* args_trim = ctor_args;  /* Declare outside if block */
            const char* new_pos = strstr(line, "new ");
            if (new_pos) {
                const char* paren = strchr(new_pos, '(');
                if (paren) {
                    paren++; /* Skip ( */
                    int k = 0;
                    while (*paren && *paren != ')' && k < 255) {
                        ctor_args[k++] = *paren++;
                    }
                    ctor_args[k] = '\0';
                    
                    /* Trim whitespace */
                    while (*args_trim == ' ' || *args_trim == '\t') args_trim++;
                    size_t args_len = strlen(args_trim);
                    while (args_len > 0 && (args_trim[args_len-1] == ' ' || args_trim[args_len-1] == '\t')) {
                        args_trim[--args_len] = '\0';
                    }
                }
            }
            
            /* Check if this is an assignment: Type var = new Type() */
            const char* eq = strchr(line, '=');
            if (eq) {
                /* Extract variable name */
                char var_name[64] = {0};
                const char* var_start = line;
                while (*var_start == ' ' || *var_start == '\t') var_start++;
                
                /* Skip type if present (e.g., "Point p = new Point()") */
                const char* space = strchr(var_start, ' ');
                if (space && space < eq) {
                    /* Variable name is after type */
                    var_start = space + 1;
                    while (*var_start == ' ' || *var_start == '\t') var_start++;
                }
                
                /* Extract variable name */
                int j = 0;
                while (var_start[j] && (isalnum(var_start[j]) || var_start[j] == '_') && j < 63) {
                    var_name[j] = var_start[j];
                    j++;
                }
                var_name[j] = '\0';
                
                /* Output: Type var = Type_new(args); */
                translator_write_indent(translator);
                if (strlen(args_trim) > 0) {
                    fprintf(translator->output, "%s %s = %s_new(%s);\n", class_name, var_name, class_name, args_trim);
                } else {
                    fprintf(translator->output, "%s %s = %s_new();\n", class_name, var_name, class_name);
                }
                translator_register_object(translator, var_name, class_name);
            } else {
                /* Standalone: new Point(args) -> Point_new(args); */
                translator_write_indent(translator);
                if (strlen(args_trim) > 0) {
                    fprintf(translator->output, "%s_new(%s);\n", class_name, args_trim);
                } else {
                    fprintf(translator->output, "%s_new();\n", class_name);
                }
            }
            return;
        }
    }
    
    /* Check for method call */
    if (translator_is_method_call(line)) {
        char obj_name[64] = {0};
        char method_call[256] = {0};
        char c_call[512] = {0};
        
        if (translator_extract_method_call(line, obj_name, sizeof(obj_name), method_call, sizeof(method_call))) {
            translator_convert_method_call(obj_name, method_call, c_call, sizeof(c_call));
            translator_write_indent(translator);
            fprintf(translator->output, "%s;\n", c_call);
            return;
        }
    }
    
    /* Check for function call */
    if (translator_is_function_call(line)) {
        /* Function calls in Hust and C have the same syntax */
        /* Just copy as-is, but ensure semicolon */
        translator_write_indent(translator);
        fprintf(translator->output, "%s", line);
        if (!strchr(line, ';')) {
            fprintf(translator->output, ";");
        }
        fprintf(translator->output, "\n");
        return;
    }
    
    /* Default: copy as-is */
    translator_write_indent(translator);
    fprintf(translator->output, "%s\n", line);
}

/* ============================================
 * Control Flow Translation Helpers
 * ============================================ */

/* Helper: Extract condition from control flow statement */
static bool translator_extract_condition(const char* line, const char* keyword, char* condition, size_t cond_size) {
    if (!line || !keyword || !condition || cond_size == 0) return false;
    
    /* Find keyword */
    const char* kw_pos = strstr(line, keyword);
    if (!kw_pos) return false;
    
    /* Skip keyword and whitespace */
    kw_pos += strlen(keyword);
    while (*kw_pos == ' ' || *kw_pos == '\t') kw_pos++;
    
    /* Expect opening paren */
    if (*kw_pos != '(') return false;
    kw_pos++;
    
    /* Find closing paren (matching) */
    int paren_count = 1;
    const char* end = kw_pos;
    while (*end && paren_count > 0) {
        if (*end == '(') paren_count++;
        else if (*end == ')') paren_count--;
        if (paren_count > 0) end++;
    }
    
    if (paren_count != 0) return false;  /* Unbalanced parens */
    
    /* Extract condition */
    size_t len = end - kw_pos;
    if (len >= cond_size) len = cond_size - 1;
    strncpy(condition, kw_pos, len);
    condition[len] = '\0';
    
    return true;
}

/* Helper: Convert Hust types in condition to C types */
static void translator_convert_condition_types(char* condition, size_t cond_size) {
    if (!condition || cond_size == 0) return;
    
    /* For now, handle simple type conversions in condition */
    /* TODO: More sophisticated type conversion */
    (void)cond_size;  /* Unused for now */
}

/* Helper: Translate if statement */
static void translator_translate_if(Translator* translator, const char* line) {
    if (!translator || !line) return;
    
    char condition[256] = {0};
    if (!translator_extract_condition(line, "if", condition, sizeof(condition))) {
        /* Fallback: copy as-is */
        translator_write_indent(translator);
        fprintf(translator->output, "%s\n", line);
        return;
    }
    
    translator_convert_condition_types(condition, sizeof(condition));
    
    translator_write_indent(translator);
    fprintf(translator->output, "if (%s) {\n", condition);
    translator->indent_level++;
}

/* Helper: Translate while statement */
static void translator_translate_while(Translator* translator, const char* line) {
    if (!translator || !line) return;
    
    char condition[256] = {0};
    if (!translator_extract_condition(line, "while", condition, sizeof(condition))) {
        /* Fallback: copy as-is */
        translator_write_indent(translator);
        fprintf(translator->output, "%s\n", line);
        return;
    }
    
    translator_convert_condition_types(condition, sizeof(condition));
    
    translator_write_indent(translator);
    fprintf(translator->output, "while (%s) {\n", condition);
    translator->indent_level++;
}

/* Helper: Translate for statement */
static void translator_translate_for(Translator* translator, const char* line) {
    if (!translator || !line) return;
    
    /* Extract the three parts of for loop: init; condition; increment */
    const char* for_pos = strstr(line, "for");
    if (!for_pos) {
        translator_write_indent(translator);
        fprintf(translator->output, "%s\n", line);
        return;
    }
    
    /* Skip 'for' and whitespace */
    for_pos += 3;
    while (*for_pos == ' ' || *for_pos == '\t') for_pos++;
    
    /* Expect opening paren */
    if (*for_pos != '(') {
        translator_write_indent(translator);
        fprintf(translator->output, "%s\n", line);
        return;
    }
    for_pos++;
    
    /* Find the three parts separated by semicolons */
    char init[128] = {0};
    char condition[128] = {0};
    char increment[128] = {0};
    
    int part = 0;
    int j = 0;
    int paren_depth = 0;
    int brace_depth = 0;
    const char* p = for_pos;
    const char* after_header = NULL;
    
    while (*p) {
        if (*p == '(') {
            paren_depth++;
        } else if (*p == ')') {
            if (paren_depth == 0) {
                after_header = p + 1;
                break;
            }
            paren_depth--;
        } else if (*p == '{') {
            brace_depth++;
        } else if (*p == '}') {
            if (brace_depth > 0) brace_depth--;
        }
        
        if (*p == ';' && brace_depth == 0 && paren_depth == 0) {
            part++;
            j = 0;
            p++;
            continue;
        }
        
        if (part == 0 && j < 127) {
            init[j++] = *p;
        } else if (part == 1 && j < 127) {
            condition[j++] = *p;
        } else if (part == 2 && j < 127) {
            increment[j++] = *p;
        }
        p++;
    }
    
    /* Null terminate */
    if (part >= 0) init[strlen(init)] = '\0';
    if (part >= 1) condition[strlen(condition)] = '\0';
    if (part >= 2) increment[strlen(increment)] = '\0';
    
    /* Trim whitespace */
    char* init_trim = init;
    char* cond_trim = condition;
    char* incr_trim = increment;
    
    while (*init_trim == ' ' || *init_trim == '\t') init_trim++;
    while (*cond_trim == ' ' || *cond_trim == '\t') cond_trim++;
    while (*incr_trim == ' ' || *incr_trim == '\t') incr_trim++;
    
    /* A block update { ... } is not valid C for-update syntax. */
    char incr_clean[128] = {0};
    if (incr_trim[0] == '{') {
        const char* open = incr_trim + 1;
        const char* close = strrchr(open, '}');
        if (close) {
            size_t len = (size_t)(close - open);
            if (len >= sizeof(incr_clean)) len = sizeof(incr_clean) - 1;
            memcpy(incr_clean, open, len);
            incr_clean[len] = '\0';
            
            char* s = incr_clean;
            while (*s == ' ' || *s == '\t') s++;
            char* e = s + strlen(s);
            while (e > s && (e[-1] == ' ' || e[-1] == '\t' || e[-1] == ';')) *--e = '\0';
            memmove(incr_clean, s, strlen(s) + 1);
            
            /* Multiple statements become a comma expression. */
            for (char* q = incr_clean; *q; q++) {
                if (*q == ';') *q = ',';
            }
            e = incr_clean + strlen(incr_clean);
            while (e > incr_clean && (e[-1] == ',' || e[-1] == ' ')) *--e = '\0';
        } else {
            strncpy(incr_clean, incr_trim, sizeof(incr_clean) - 1);
        }
    } else {
        strncpy(incr_clean, incr_trim, sizeof(incr_clean) - 1);
    }
    
    /* Single-statement loop body: for (...) statement; */
    const char* body = after_header;
    if (body) {
        while (*body == ' ' || *body == '\t') body++;
    }
    bool single_body = (body && *body != '\0' && *body != '{');
    
    /* Convert init part (may contain type declaration) */
    char c_init[256] = {0};
    if (strlen(init_trim) > 0) {
        /* Check if it starts with a type */
        if (strncmp(init_trim, "i32 ", 4) == 0) {
            snprintf(c_init, sizeof(c_init), "int32_t %s", init_trim + 4);
        } else if (strncmp(init_trim, "i64 ", 4) == 0) {
            snprintf(c_init, sizeof(c_init), "int64_t %s", init_trim + 4);
        } else if (strncmp(init_trim, "i16 ", 4) == 0) {
            snprintf(c_init, sizeof(c_init), "int16_t %s", init_trim + 4);
        } else if (strncmp(init_trim, "f32 ", 4) == 0) {
            snprintf(c_init, sizeof(c_init), "float %s", init_trim + 4);
        } else if (strncmp(init_trim, "f64 ", 4) == 0) {
            snprintf(c_init, sizeof(c_init), "double %s", init_trim + 4);
        } else if (strncmp(init_trim, "bool ", 5) == 0) {
            snprintf(c_init, sizeof(c_init), "bool %s", init_trim + 5);
        } else if (strncmp(init_trim, "char ", 5) == 0) {
            snprintf(c_init, sizeof(c_init), "char %s", init_trim + 5);
        } else {
            strncpy(c_init, init_trim, sizeof(c_init) - 1);
        }
    }
    
    /* Clean up condition: remove outer parens if they wrap the whole condition */
    char c_condition[256] = {0};
    strncpy(c_condition, cond_trim, sizeof(c_condition) - 1);
    
    char c_cond_rewritten[256] = {0};
    if (translator_rewrite_len_calls(translator, c_condition, c_cond_rewritten,
                                     sizeof(c_cond_rewritten))) {
        strncpy(c_condition, c_cond_rewritten, sizeof(c_condition) - 1);
    }
    
    /* Simple approach: just copy condition as-is, C compiler can handle extra parens */
    /* The issue is unbalanced parens from parsing, so let's fix that */
    size_t cond_len = strlen(c_condition);
    
    /* Count open and close parens */
    int open_parens = 0;
    int close_parens = 0;
    for (size_t k = 0; k < cond_len; k++) {
        if (c_condition[k] == '(') open_parens++;
        else if (c_condition[k] == ')') close_parens++;
    }
    
    /* Add missing close parens */
    while (open_parens > close_parens && strlen(c_condition) < sizeof(c_condition) - 2) {
        strcat(c_condition, ")");
        close_parens++;
    }
    
    /* Remove extra close parens at the end */
    while (close_parens > open_parens && cond_len > 0 && c_condition[cond_len - 1] == ')') {
        c_condition[cond_len - 1] = '\0';
        cond_len--;
        close_parens--;
    }
    
    /* Output for loop */
    translator_write_indent(translator);
    fprintf(translator->output, "for (%s; %s; %s) {\n", c_init, c_condition, incr_clean);
    translator->indent_level++;
    
    if (single_body) {
        translator_write_indent(translator);
        fprintf(translator->output, "%s\n", body);
        translator->indent_level--;
        translator_write_indent(translator);
        fprintf(translator->output, "}\n");
    }
}

/* Translate control flow */
void translator_translate_control_flow(Translator* translator, ASTNode* node) {
    if (!translator || !node || !node->value) return;
    
    const char* line = node->value;
    
    /* Skip leading whitespace */
    while (*line == ' ' || *line == '\t') line++;
    
    /* Check for else */
    if (strncmp(line, "else", 4) == 0) {
        translator->indent_level--;
        translator_write_indent(translator);
        
        /* Check for else if */
        if (strncmp(line, "else if", 7) == 0) {
            /* Handle as if with else prefix */
            char condition[256] = {0};
            if (translator_extract_condition(line, "if", condition, sizeof(condition))) {
                fprintf(translator->output, "else if (%s) {\n", condition);
                translator->indent_level++;
                return;
            }
        } else {
            /* Plain else */
            fprintf(translator->output, "else {\n");
            translator->indent_level++;
            return;
        }
    }
    
    /* Dispatch to specific control flow translators */
    if (strncmp(line, "match ", 6) == 0) {
        translator_translate_match(translator, line);
    } else if (strncmp(line, "if", 2) == 0) {
        translator_translate_if(translator, line);
    } else if (strncmp(line, "while", 5) == 0) {
        translator_translate_while(translator, line);
    } else if (strncmp(line, "for", 3) == 0) {
        translator_translate_for(translator, line);
    } else {
        /* Fallback: copy as-is */
        translator_write_indent(translator);
        fprintf(translator->output, "%s\n", line);
    }
}
