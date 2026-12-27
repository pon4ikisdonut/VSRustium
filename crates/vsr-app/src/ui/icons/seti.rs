//! Static Seti associations and colors. See assets/NOTICE.md.

pub(super) fn named(name: &str) -> Option<(char, u32, u32)> {
    Some(match name {
        "babel.config.cjs" | "babel.config.js" | "babel.config.json" => {
            ('\u{e006}', 0xcbcb41, 0xb7b73b)
        }
        "build" | "build.bazel" | "workspace" | "workspace.bazel" => {
            ('\u{e007}', 0x8dc149, 0x7fae42)
        }
        "bower.json" => ('\u{e009}', 0xe37933, 0xcc6d2e),
        "changelog" | "changelog.md" | "changelog.txt" | "changes" | "changes.md"
        | "changes.txt" | "version" | "version.md" | "version.txt" => {
            ('\u{e012}', 0x519aba, 0x498ba7)
        }
        "mime.types" => ('\u{e019}', 0x6d8086, 0x627379),
        "dockerfile" => ('\u{e025}', 0x519aba, 0x498ba7),
        "docker-healthcheck" => ('\u{e025}', 0x8dc149, 0x7fae42),
        "eslint.config.js" => ('\u{e02c}', 0xa074c4, 0x9068b0),
        "firebase.json" => ('\u{e030}', 0xe37933, 0xcc6d2e),
        "geckodriver" => ('\u{e031}', 0xe37933, 0xcc6d2e),
        "gruntfile.babel.js" | "gruntfile.coffee" | "gruntfile.js" => {
            ('\u{e03f}', 0xe37933, 0xcc6d2e)
        }
        "gulpfile" | "gulpfile.js" => ('\u{e040}', 0xcc3e44, 0xb8383d),
        "procfile" => ('\u{e046}', 0xa074c4, 0x9068b0),
        "mix" => ('\u{e047}', 0xcc3e44, 0xb8383d),
        "readme" | "readme.md" | "readme.txt" => ('\u{e04d}', 0x519aba, 0x498ba7),
        "ionic.config.json" | "ionic.project" => ('\u{e04e}', 0x519aba, 0x498ba7),
        "jenkinsfile" => ('\u{e052}', 0xcc3e44, 0xb8383d),
        "swagger.json" | "swagger.yaml" | "swagger.yml" => ('\u{e055}', 0x8dc149, 0x7fae42),
        "karma.conf.cjs" | "karma.conf.coffee" | "karma.conf.js" | "karma.conf.mjs" => {
            ('\u{e057}', 0x8dc149, 0x7fae42)
        }
        "copying" | "copying.md" | "copying.txt" | "licence" | "licence.md" | "licence.txt"
        | "license" | "license.md" | "license.txt" => ('\u{e05a}', 0xcbcb41, 0xb7b73b),
        "compiling" | "compiling.md" | "compiling.txt" => ('\u{e05a}', 0xe37933, 0xcc6d2e),
        "contributing" | "contributing.md" | "contributing.txt" => ('\u{e05a}', 0xcc3e44, 0xb8383d),
        "gnumakefile" | "makefile" => ('\u{e05f}', 0xe37933, 0xcc6d2e),
        "qmakefile" => ('\u{e05f}', 0xa074c4, 0x9068b0),
        "omakefile" => ('\u{e05f}', 0x6d8086, 0x627379),
        "cmakelists.txt" => ('\u{e05f}', 0x519aba, 0x498ba7),
        "mvnw" | "pom.xml" => ('\u{e061}', 0xcc3e44, 0xb8383d),
        "npm-debug.log" => ('\u{e068}', 0x41535b, 0x3b4b52),
        "platformio.ini" => ('\u{e073}', 0xe37933, 0xcc6d2e),
        "rollup.config.js" => ('\u{e080}', 0xcc3e44, 0xb8383d),
        "sass-lint.yml" => ('\u{e084}', 0xf55385, 0xdd4b78),
        "stylelint.config.cjs" | "stylelint.config.js" | "stylelint.config.mjs" => {
            ('\u{e08d}', 0xd4d7d6, 0xbfc2c1)
        }
        "todo" | "todo.md" | "todo.txt" => ('\u{e096}', 0xd4d7d6, 0x555555),
        "tsconfig.json" => ('\u{e097}', 0x519aba, 0x498ba7),
        "vite.config.cjs" | "vite.config.cts" | "vite.config.js" | "vite.config.mjs"
        | "vite.config.mts" | "vite.config.ts" => ('\u{e09c}', 0xcbcb41, 0xb7b73b),
        "webpack.common.cjs"
        | "webpack.common.js"
        | "webpack.common.mjs"
        | "webpack.common.ts"
        | "webpack.config.build.cjs"
        | "webpack.config.build.js"
        | "webpack.config.build.mjs"
        | "webpack.config.build.ts"
        | "webpack.config.cjs"
        | "webpack.config.js"
        | "webpack.config.mjs"
        | "webpack.config.ts"
        | "webpack.dev.cjs"
        | "webpack.dev.js"
        | "webpack.dev.mjs"
        | "webpack.dev.ts"
        | "webpack.prod.cjs"
        | "webpack.prod.js"
        | "webpack.prod.mjs"
        | "webpack.prod.ts" => ('\u{e0a0}', 0x519aba, 0x498ba7),
        "yarn.clean" | "yarn.lock" => ('\u{e0a6}', 0x519aba, 0x498ba7),
        _ => return None,
    })
}

pub(super) fn extension(name: &str) -> Option<(char, u32, u32)> {
    Some(match name {
        "r" | "rmd" => ('\u{e001}', 0x519aba, 0x498ba7),
        "ad" | "argdown" => ('\u{e003}', 0x519aba, 0x498ba7),
        "asm" | "s" => ('\u{e004}', 0xcc3e44, 0xb8383d),
        "flac" | "mp3" | "ogg" | "wav" => ('\u{e005}', 0xa074c4, 0x9068b0),
        "babelrc" | "babelrc.cjs" | "babelrc.js" => ('\u{e006}', 0xcbcb41, 0xb7b73b),
        "bazel" | "bazelignore" | "bazelversion" | "build" | "bzl" | "workspace" => {
            ('\u{e007}', 0x8dc149, 0x7fae42)
        }
        "bazelrc" => ('\u{e007}', 0x4d5a5e, 0x455155),
        "bicep" => ('\u{e008}', 0x519aba, 0x498ba7),
        "bowerrc" => ('\u{e009}', 0xe37933, 0xcc6d2e),
        "bsl" => ('\u{e00a}', 0xcc3e44, 0xb8383d),
        "c" => ('\u{e00c}', 0x519aba, 0x498ba7),
        "cs" => ('\u{e00b}', 0x519aba, 0x498ba7),
        "h" => ('\u{e00c}', 0xa074c4, 0x9068b0),
        "cake" => ('\u{e00d}', 0xcc3e44, 0xb8383d),
        "ctp" => ('\u{e00e}', 0xcc3e44, 0xb8383d),
        "tmp" => ('\u{e012}', 0x6d8086, 0x627379),
        "edn" => ('\u{e013}', 0x519aba, 0x498ba7),
        "codeclimate.yml" => ('\u{e014}', 0x8dc149, 0x7fae42),
        "litcoffee" => ('\u{e016}', 0xcbcb41, 0xb7b73b),
        "cfc" | "cfm" => ('\u{e018}', 0x519aba, 0x498ba7),
        "config" | "direnv" | "env" | "htaccess" | "slugignore" | "static" | "toml" => {
            ('\u{e019}', 0x6d8086, 0x627379)
        }
        "cc" | "cpp" | "cxx" => ('\u{e01a}', 0x519aba, 0x498ba7),
        "h++" | "hh" | "hpp" | "hxx" => ('\u{e01a}', 0xa074c4, 0x9068b0),
        "cr" => ('\u{e01b}', 0xd4d7d6, 0xbfc2c1),
        "ecr" | "slang" => ('\u{e01c}', 0xd4d7d6, 0xbfc2c1),
        "css" | "css.map" | "sss" => ('\u{e01d}', 0x519aba, 0x498ba7),
        "csv" => ('\u{e01e}', 0x8dc149, 0x7fae42),
        "cuh" | "hu" => ('\u{e01f}', 0xa074c4, 0x9068b0),
        "d" => ('\u{e020}', 0xcc3e44, 0xb8383d),
        "dart" => ('\u{e021}', 0x519aba, 0x498ba7),
        "sql" => ('\u{e022}', 0xf55385, 0xdd4b78),
        "soql" => ('\u{e022}', 0x519aba, 0x498ba7),
        "dockerignore" => ('\u{e025}', 0x4d5a5e, 0x455155),
        "ejs" => ('\u{e027}', 0xcbcb41, 0xb7b73b),
        "ex" => ('\u{e028}', 0xa074c4, 0x9068b0),
        "exs" => ('\u{e029}', 0xa074c4, 0x9068b0),
        "elm" => ('\u{e02a}', 0x519aba, 0x498ba7),
        "eslintrc" | "eslintrc.cjs" | "eslintrc.js" | "eslintrc.json" | "eslintrc.yaml"
        | "eslintrc.yml" => ('\u{e02c}', 0xa074c4, 0x9068b0),
        "eslintignore" => ('\u{e02c}', 0x4d5a5e, 0x455155),
        "sol" => ('\u{e02d}', 0x519aba, 0x498ba7),
        "ico" => ('\u{e02f}', 0xcbcb41, 0xb7b73b),
        "firebaserc" => ('\u{e030}', 0xe37933, 0xcc6d2e),
        "eot" | "otf" | "ttf" | "woff" | "woff2" => ('\u{e033}', 0xcc3e44, 0xb8383d),
        "gitattributes" | "gitconfig" | "gitignore" | "gitkeep" | "gitmodules" => {
            ('\u{e034}', 0x41535b, 0x3b4b52)
        }
        "github-issues" => ('\u{e037}', 0xd4d7d6, 0xbfc2c1),
        "gitlab-ci.yml" => ('\u{e038}', 0xe37933, 0xcc6d2e),
        "article" | "slide" => ('\u{e039}', 0x519aba, 0x498ba7),
        "go" => ('\u{e03a}', 0x519aba, 0x498ba7),
        "gd" => ('\u{e03b}', 0x519aba, 0x498ba7),
        "godot" => ('\u{e03b}', 0xcc3e44, 0xb8383d),
        "tres" => ('\u{e03b}', 0xcbcb41, 0xb7b73b),
        "tscn" => ('\u{e03b}', 0xa074c4, 0x9068b0),
        "gradle" => ('\u{e03c}', 0x519aba, 0x498ba7),
        "gsp" => ('\u{e03d}', 0x8dc149, 0x7fae42),
        "gql" | "graphql" | "graphqls" => ('\u{e03e}', 0xf55385, 0xdd4b78),
        "hack" => ('\u{e041}', 0xe37933, 0xcc6d2e),
        "haml" => ('\u{e042}', 0xcc3e44, 0xb8383d),
        "happenings" => ('\u{e043}', 0x519aba, 0x498ba7),
        "hs" | "lhs" => ('\u{e044}', 0xa074c4, 0x9068b0),
        "hx" => ('\u{e045}', 0xe37933, 0xcc6d2e),
        "hxs" => ('\u{e045}', 0xcbcb41, 0xb7b73b),
        "hxp" => ('\u{e045}', 0x519aba, 0x498ba7),
        "hxml" => ('\u{e045}', 0xa074c4, 0x9068b0),
        "aspx" => ('\u{e048}', 0x519aba, 0x498ba7),
        "ascx" => ('\u{e048}', 0x8dc149, 0x7fae42),
        "asax" | "master" => ('\u{e048}', 0xcbcb41, 0xb7b73b),
        "component" | "htm" | "html" | "xhtml" => ('\u{e048}', 0xe37933, 0xcc6d2e),
        "erb" | "erb.html" | "html.erb" => ('\u{e049}', 0xcc3e44, 0xb8383d),
        "ds_store" => ('\u{e04a}', 0x41535b, 0x3b4b52),
        "ai" => ('\u{e04b}', 0xcbcb41, 0xb7b73b),
        "avif" | "gif" | "jpeg" | "jpg" | "png" | "pxm" | "svgx" | "tiff" | "webp" => {
            ('\u{e04c}', 0xa074c4, 0x9068b0)
        }
        "jade" => ('\u{e04f}', 0xcc3e44, 0xb8383d),
        "classpath" | "java" => ('\u{e050}', 0xcc3e44, 0xb8383d),
        "class" => ('\u{e050}', 0x519aba, 0x498ba7),
        "cjs" | "cjs.map" | "es" | "es5" | "es7" | "js" | "js.map" | "mjs" | "mjs.map" => {
            ('\u{e051}', 0xcbcb41, 0xb7b73b)
        }
        "spec.cjs" | "spec.js" | "spec.mjs" | "test.cjs" | "test.js" | "test.mjs" => {
            ('\u{e051}', 0xe37933, 0xcc6d2e)
        }
        "jscsrc" | "jshintrc" => ('\u{e051}', 0x519aba, 0x498ba7),
        "jinja" | "jinja2" => ('\u{e053}', 0xcc3e44, 0xb8383d),
        "cson" | "json" | "jsonc" | "jsonl" => ('\u{e055}', 0xcbcb41, 0xb7b73b),
        "kt" | "kts" => ('\u{e058}', 0xe37933, 0xcc6d2e),
        "less" => ('\u{e059}', 0x519aba, 0x498ba7),
        "liquid" => ('\u{e05b}', 0x8dc149, 0x7fae42),
        "ls" => ('\u{e05c}', 0x519aba, 0x498ba7),
        "cer" | "cert" | "crt" | "key" | "pem" => ('\u{e05d}', 0x8dc149, 0x7fae42),
        "lua" => ('\u{e05e}', 0x519aba, 0x498ba7),
        "markdown" | "md" | "mdx" => ('\u{e060}', 0x519aba, 0x498ba7),
        "mdo" => ('\u{e062}', 0xcc3e44, 0xb8383d),
        "mustache" | "stache" => ('\u{e063}', 0xe37933, 0xcc6d2e),
        "nim" | "nims" => ('\u{e065}', 0xcbcb41, 0xb7b73b),
        "ipynb" => ('\u{e066}', 0x519aba, 0x498ba7),
        "npm-debug.log" => ('\u{e067}', 0x41535b, 0x3b4b52),
        "npmignore" | "npmrc" => ('\u{e067}', 0xcc3e44, 0xb8383d),
        "nj" | "njk" | "njs" | "nunj" | "nunjs" | "nunjucks" => ('\u{e069}', 0x8dc149, 0x7fae42),
        "cmx" | "cmxa" | "ml" | "mli" => ('\u{e06a}', 0xe37933, 0xcc6d2e),
        "odata" => ('\u{e06b}', 0xe37933, 0xcc6d2e),
        "pddl" => ('\u{e06c}', 0xa074c4, 0x9068b0),
        "pdf" => ('\u{e06d}', 0xcc3e44, 0xb8383d),
        "psd" => ('\u{e06f}', 0x519aba, 0x498ba7),
        "php" | "php.inc" => ('\u{e070}', 0xa074c4, 0x9068b0),
        "pipeline" => ('\u{e071}', 0xe37933, 0xcc6d2e),
        "plan" => ('\u{e072}', 0x8dc149, 0x7fae42),
        "ps1" => ('\u{e074}', 0x519aba, 0x498ba7),
        "prisma" => ('\u{e075}', 0x519aba, 0x498ba7),
        "pro" => ('\u{e077}', 0xe37933, 0xcc6d2e),
        "epp" | "pp" => ('\u{e079}', 0xcbcb41, 0xb7b73b),
        "purs" => ('\u{e07a}', 0xd4d7d6, 0xbfc2c1),
        "py" | "pyi" | "pyw" => ('\u{e07b}', 0x519aba, 0x498ba7),
        "cjsx" | "jsx" | "tsx" => ('\u{e07d}', 0x519aba, 0x498ba7),
        "spec.jsx" | "spec.tsx" | "test.jsx" | "test.tsx" => ('\u{e07d}', 0xe37933, 0xcc6d2e),
        "re" => ('\u{e07e}', 0xcc3e44, 0xb8383d),
        "res" => ('\u{e07f}', 0xcc3e44, 0xb8383d),
        "resi" => ('\u{e07f}', 0xf55385, 0xdd4b78),
        "rb" => ('\u{e081}', 0xcc3e44, 0xb8383d),
        "rs" => ('\u{e082}', 0x6d8086, 0x627379),
        "apex" | "cls" => ('\u{e083}', 0x519aba, 0x498ba7),
        "sass" | "scss" => ('\u{e084}', 0xf55385, 0xdd4b78),
        "sbt" => ('\u{e085}', 0x519aba, 0x498ba7),
        "scala" => ('\u{e086}', 0xcc3e44, 0xb8383d),
        "bash" | "bashrc" | "fish" | "ksh" | "profile" | "sh" | "zsh" | "zshrc" => {
            ('\u{e089}', 0x8dc149, 0x7fae42)
        }
        "slim" => ('\u{e08a}', 0xe37933, 0xcc6d2e),
        "smarty.tpl" | "tpl" => ('\u{e08b}', 0xcbcb41, 0xb7b73b),
        "springbeans" => ('\u{e08c}', 0x8dc149, 0x7fae42),
        "stylelintrc" | "stylelintrc.js" | "stylelintrc.json" | "stylelintrc.yaml"
        | "stylelintrc.yml" => ('\u{e08d}', 0xd4d7d6, 0xbfc2c1),
        "stylelintignore" => ('\u{e08d}', 0x4d5a5e, 0x455155),
        "styl" => ('\u{e08e}', 0x8dc149, 0x7fae42),
        "sublime-project" | "sublime-workspace" => ('\u{e08f}', 0xe37933, 0xcc6d2e),
        "svelte" => ('\u{e090}', 0xcc3e44, 0xb8383d),
        "svg" => ('\u{e091}', 0xa074c4, 0x9068b0),
        "3dm" | "3ds" | "dae" | "obj" | "stl" => ('\u{e091}', 0x519aba, 0x498ba7),
        "swift" => ('\u{e092}', 0xe37933, 0xcc6d2e),
        "tf" | "tf.json" | "tfvars" | "tfvars.json" => ('\u{e093}', 0xa074c4, 0x9068b0),
        "dtx" => ('\u{e094}', 0xe37933, 0xcc6d2e),
        "ins" => ('\u{e094}', 0xd4d7d6, 0xbfc2c1),
        "twig" => ('\u{e098}', 0x8dc149, 0x7fae42),
        "cts" | "mts" | "ts" => ('\u{e099}', 0x519aba, 0x498ba7),
        "spec.ts" | "test.ts" => ('\u{e099}', 0xe37933, 0xcc6d2e),
        "vala" | "vapi" => ('\u{e09a}', 0x6d8086, 0x627379),
        "avi" | "mov" | "mp4" | "mpg" | "ogv" | "webm" => ('\u{e09b}', 0xf55385, 0xdd4b78),
        "vue" => ('\u{e09d}', 0x8dc149, 0x7fae42),
        "wasm" => ('\u{e09e}', 0xa074c4, 0x9068b0),
        "wat" => ('\u{e09f}', 0xa074c4, 0x9068b0),
        "wgt" => ('\u{e0a1}', 0x519aba, 0x498ba7),
        "bat" | "cmd" => ('\u{e0a2}', 0x519aba, 0x498ba7),
        "doc" | "docx" => ('\u{e0a3}', 0x519aba, 0x498ba7),
        "xls" | "xlsx" => ('\u{e0a4}', 0x8dc149, 0x7fae42),
        "xml" => ('\u{e0a5}', 0xe37933, 0xcc6d2e),
        "yaml" | "yml" => ('\u{e0a7}', 0xa074c4, 0x9068b0),
        "zig" => ('\u{e0a8}', 0xe37933, 0xcc6d2e),
        "jar" => ('\u{e0a9}', 0xcc3e44, 0xb8383d),
        "zip" => ('\u{e0a9}', 0x6d8086, 0x627379),
        _ => return None,
    })
}
