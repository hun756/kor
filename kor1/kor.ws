workspace "kor1" {
    targets {
        windows = "sys.pal_windows"
        linux = "sys.pal_linux"
        wasm32 = "sys.pal_wasm"
        wasm = "sys.pal_wasm"
        sim = "sys.pal.sim"
        portable = "sys.pal"
        canonical = "sys.pal"
    }
    layer core {
        modules = ["core.atomic", "core.intrinsics.mem", "core.intrinsics.bits", "core.intrinsics.arith", "core.intrinsics.cpu", "core.intrinsics.wasm", "core.intrinsics.float", "core.text", "core.time", "core.time.rate", "core.time.civil", "core.hash.crc32c", "core.fmt.sink"]
        allow = []
        ceilings = ["-Io", "-Fs"]
    }
    layer sys {
        modules = ["sys.rt", "sys.pal", "sys.pal.contract", "sys.fs", "sys.backend", "sys.sync", "sys.simd", "rt.context", "rt.panic", "rt.start"]
        allow = ["core"]
    }
    layer std {
        modules = ["std.list", "std.str", "std.interner", "std.map", "std.raw_table", "std.fmt.spec", "std.fmt.sink", "std.fmt.num", "std.fmt.float", "std.fmt.struct_fmt", "std.text", "std.string", "std.json", "std.sim.types", "std.sim.disk", "std.sim.net", "std.sim", "std.path", "std.fs.core", "std.io.core", "std.io.pipe", "std.io.buf", "std.io.wire", "std.io.adapt", "std.io.policy", "std.fs.path", "std.fs.handle", "std.fs.policy", "std.fs.walk", "std.fs.sim", "std.time", "std.arena.core", "std.arena.slab", "std.arena.scratch", "std.context.core", "std.context.bag", "std.context.tls", "std.context.scope", "std.env.core", "std.env.secret", "std.env.dotenv", "std.env.dirs", "std.env.bind", "std.env.os", "std.alloc.core", "std.alloc.slab", "std.alloc.bump", "std.alloc.hardening", "std.alloc.compose", "std.list_sort", "std.slice", "std.deque.raw", "std.deque.core", "std.deque.storage", "std.deque", "std.flat_core", "std.flat_map", "std.frozen_map", "std.slot_map", "std.hash.blake3.types", "std.hash.blake3.core", "std.hash.blake3.merkle", "std.hash.blake3", "std.channel.core", "std.channel.spsc", "std.channel.bip", "std.channel.mpmc", "std.channel.sync", "std.policy.traits", "std.policy.dataflow", "std.policy.guards", "std.policy.exec", "std.lockfree", "std.sharded_map", "std.compute.types", "std.compute.buffer", "std.compute.kernel", "std.compute.graph", "std.executor.core", "std.executor.task", "std.executor.combinators", "std.executor.worksteal", "std.executor.scheduler", "std.assurance.rng", "std.assurance.tape", "std.assurance.fuzz", "std.assurance.bench", "std.assurance"]
        allow = ["sys", "core"]
        ceilings = ["-Io"]
    }
    layer syntax {
        modules = ["syntax.kind", "syntax.lexer", "syntax.tree", "syntax.builder", "syntax.ast", "syntax.parser_core", "syntax.parser_types", "syntax.parser_expr", "syntax.parser_decl", "syntax.parser_decl_items", "syntax.parser_decl_members", "syntax.parser", "syntax.doc", "syntax.ast_gen", "syntax.parse_hook", "syntax.expr_types", "syntax.expr_patterns", "syntax.expr_control", "syntax.expr_postfix", "syntax.expr_primary"]
        allow = ["std"]
        ceilings = ["-Io", "-Fs"]
    }
    layer hir {
        modules = ["hir.types", "hir.lower"]
        allow = ["std", "syntax"]
        ceilings = ["-Io", "-Fs"]
    }
    layer ws {
        modules = ["ws.manifest", "ws.pkg"]
        allow = ["std", "syntax"]
        ceilings = ["-Io", "-Fs"]
    }
    layer sema {
        modules = ["sema.diag", "sema.effects.mask", "sema.effects.capture", "sema.effects.graph", "sema.effects.gates", "sema.effects", "sema.assoc", "sema.ty", "sema.units", "sema.model", "sema.model_with", "sema.model_any", "sema.body", "sema.derive", "sema.body_hook", "sema.body_base", "sema.effect_audit", "sema.body_ops", "sema.body_expr", "sema.call_check", "sema.call_assert", "sema.call_borrow", "sema.body_walk", "sema.body_stmt", "sema.body_closure", "sema.scan", "sema.scan_spec", "sema.scan_decl", "sema.meta_eval_helpers", "sema.meta_eval", "sema.meta_func", "sema.scan_meta", "sema.intrinsics", "sema.scan_types", "sema.scan_attrs", "sema.scan_extra", "sema.check", "sema.check_types", "sema.check_caps", "sema.check_hold", "sema.check_inherit", "sema.check_impl", "sema.check_extra", "sema.check_top", "sema.check_send_share", "sema.bctx", "sema.bctx_types", "sema.bctx_preds", "sema.bctx_walk"]
        allow = ["std", "syntax", "hir", "ws"]
        ceilings = ["-Io", "-Fs"]
    }
    layer query {
        modules = ["query.db", "query.cache"]
        allow = ["std", "syntax", "hir", "ws", "sema", "sys"]
        ceilings = ["-Io", "-Fs"]
    }
    layer kir {
        modules = ["kir.types", "kir.layout", "kir.mono", "kir.ctx", "kir.drop", "kir.capability", "kir.fmt", "kir.pat", "kir.ctrl", "kir.opt", "kir.opt_helpers", "kir.opt_workers", "kir.opt_release", "kir.opt_bce", "kir.emit", "kir.emit_inst", "kir.emit_ops", "kir.emit_mem", "kir.emit_flow", "kir.emit_str", "kir.emit_low", "kir.emit_types", "kir.encode", "kir.encode_ops", "kir.encode_kbc", "kir.encode_extra", "kir.tymap", "kir.tymap_types", "kir.tymap_generics", "kir.tymap_mono", "kir.tymap_extra", "kir.intrinsics", "kir.lower", "kir.lower_body", "kir.lower_decl", "kir.lower_meta", "kir.lower_hook", "kir.poly_dispatch", "kir.call_lower", "kir.interp_lower", "kir.ctrl_expr", "kir.ctrl_meta", "kir.ctrl_yield", "kir.ctrl_arith", "kir.ctrl_binary", "kir.ctrl_call_args", "kir.ctrl_derive", "kir.ctrl_derive_json", "kir.ctrl_derive_write", "kir.ctrl_trap", "kir.ctrl_calls", "kir.ctrl_atomic", "kir.ctrl_closure", "kir.ctrl_iter", "kir.ctrl_for", "kir.ctrl_intrinsic", "kir.ctrl_lock", "kir.ctrl_aggregate", "kir.ctrl_stmt", "kir.ctrl_with", "kir.ctx_eval", "kir.ctx_types", "kir.ctx_lookup", "kir.ctx_meta"]
        allow = ["core", "std", "syntax", "hir", "sema", "sys"]
        ceilings = ["-Io", "-Fs"]
    }
    layer fmt {
        modules = ["fmt.config", "fmt.ir", "fmt.printer", "fmt.comments", "fmt.lower", "fmt.format"]
        allow = ["std", "syntax"]
        ceilings = ["-Io", "-Fs"]
    }
    layer app {
        modules = ["app.main", "app.audit", "app.context", "app.doc", "app.lsp_snapshot", "app.fs_walk", "bind.kabi", "bind.emit", "bind.run", "app.loader", "app.loader_db", "app.loader_emit", "app.loader_pkg", "app.loader_cache", "app.loader_extra", "app.loader_top", "app.selftest_core", "app.selftest_misc"]
        allow = ["core", "sys", "std", "syntax", "hir", "ws", "sema", "query", "kir", "fmt", "lsp"]
    }
    layer lsp {
        modules = ["lsp.json", "lsp.server", "lsp.server_doc", "lsp.server_rpc", "lsp.server_state", "lsp.server_extra"]
        allow = ["sys", "std", "syntax", "hir", "ws", "sema", "query", "kir", "app"]
    }
}