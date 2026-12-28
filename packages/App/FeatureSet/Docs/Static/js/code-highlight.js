/*
 * The docs' code highlighting, linked from Views/Partials/Head.ejs after
 * highlight.js itself, both deferred, by an address that names its content
 * (#12600).
 */
/*
 * Syntax highlighting. Only the grammars this page actually needs are
 * fetched, and a fence that declared no language is left alone: it renders
 * as plain text rather than being auto-detected, which is how shell
 * snippets used to end up labelled "PHP".
 *
 * Every value here must have a matching file in
 * Common/Server/Static/Vendor/highlight/languages.
 */
document.addEventListener('DOMContentLoaded', function () {
    var langMap = {
        'apache': 'apache', 'bash': 'bash', 'shell': 'bash', 'sh': 'bash', 'zsh': 'bash',
        'c': 'c', 'cpp': 'cpp', 'csharp': 'csharp', 'cs': 'csharp', 'css': 'css',
        'diff': 'diff', 'dns': 'dns', 'docker': 'dockerfile', 'dockerfile': 'dockerfile',
        'go': 'go', 'graphql': 'graphql', 'html': 'xml', 'http': 'http', 'ini': 'ini',
        'java': 'java', 'javascript': 'javascript', 'js': 'javascript', 'json': 'json',
        'kotlin': 'kotlin', 'lua': 'lua', 'makefile': 'makefile', 'markup': 'xml',
        'nginx': 'nginx', 'perl': 'perl', 'php': 'php', 'powershell': 'powershell',
        'python': 'python', 'py': 'python', 'r': 'r', 'rb': 'ruby', 'ruby': 'ruby',
        'rust': 'rust', 'scala': 'scala', 'sql': 'sql', 'swift': 'swift',
        'toml': 'ini', 'ts': 'typescript', 'tsx': 'typescript', 'typescript': 'typescript',
        'xml': 'xml', 'yaml': 'yaml', 'yml': 'yaml'
    };

    var inlineLangMap = {
        'hcl': 'hcl', 'terraform': 'hcl', 'tf': 'hcl',
        'markdown': 'markdown', 'md': 'markdown'
    };

    function registerHclLanguage() {
        if (typeof hljs === 'undefined' || hljs.getLanguage('hcl')) {
            return;
        }
        hljs.registerLanguage('hcl', function (h) {
            var interp = {
                className: 'subst',
                begin: '\\$\\{',
                end: '\\}',
                contains: [h.QUOTE_STRING_MODE, h.C_NUMBER_MODE]
            };
            var str = {
                className: 'string',
                begin: '"',
                end: '"',
                illegal: '\\n',
                contains: [h.BACKSLASH_ESCAPE, interp]
            };
            var heredoc = {
                className: 'string',
                begin: '<<-?(?:EOF|EOT|JSON|YAML|HCL|TEXT)\\b',
                end: '^\\s*(?:EOF|EOT|JSON|YAML|HCL|TEXT)\\b',
                contains: [interp]
            };
            return {
                name: 'HCL',
                aliases: ['terraform', 'tf'],
                keywords: {
                    keyword: 'resource data variable output locals module provider terraform required_providers required_version backend lifecycle dynamic moved import check removed for in if',
                    literal: 'true false null',
                    built_in: 'var local path each count self module data'
                },
                contains: [
                    h.HASH_COMMENT_MODE,
                    h.C_LINE_COMMENT_MODE,
                    h.C_BLOCK_COMMENT_MODE,
                    heredoc,
                    str,
                    { className: 'attr', begin: '\\b[A-Za-z_][A-Za-z0-9_-]*(?=\\s*=[^=])' },
                    { className: 'title function_', begin: '\\b[a-z_][a-z0-9_]*(?=\\()' },
                    h.C_NUMBER_MODE
                ]
            };
        });
    }

    function resolveLanguage(raw) {
        return langMap[raw] || inlineLangMap[raw] || null;
    }

    var blocks = document.querySelectorAll('.docs-code pre code[class*="language-"]');
    var needed = {};
    var hasHighlightable = false;
    blocks.forEach(function (el) {
        var match = el.className.match(/language-([\w-]+)/);
        if (!match) {
            return;
        }
        var mapped = resolveLanguage(match[1]);
        if (!mapped) {
            return;
        }
        hasHighlightable = true;
        if (mapped === 'hcl') {
            registerHclLanguage();
            return;
        }
        if (langMap[match[1]] && (typeof hljs === 'undefined' || !hljs.getLanguage(mapped))) {
            needed[mapped] = true;
        }
    });

    function highlight() {
        if (typeof hljs === 'undefined') {
            return;
        }
        registerHclLanguage();
        hljs.configure({ ignoreUnescapedHTML: true });
        blocks.forEach(function (el) {
            var match = el.className.match(/language-([\w-]+)/);
            var mapped = match ? resolveLanguage(match[1]) : null;
            if (mapped && hljs.getLanguage(mapped)) {
                hljs.highlightElement(el);
            }
        });
    }

    if (!hasHighlightable) {
        return;
    }
    var langs = Object.keys(needed);
    if (langs.length === 0) {
        highlight();
        return;
    }
    var loaded = 0;
    langs.forEach(function (lang) {
        var script = document.createElement('script');
        script.src = '/oneuptime-assets/highlight/languages/' + lang + '.min.js';
        script.async = false;
        script.onload = script.onerror = function () {
            loaded++;
            if (loaded >= langs.length) {
                highlight();
            }
        };
        document.head.appendChild(script);
    });
});
