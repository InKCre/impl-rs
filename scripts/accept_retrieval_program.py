#!/usr/bin/env python3
"""在独占开发库上显式验收检索程序合同、MCP 和 Agent。"""

import argparse
import json
import math
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
from urllib.error import HTTPError
from urllib.parse import unquote, urlsplit
from urllib.request import Request, urlopen
import uuid

from acceptance import Journey, ROOT
from retrieval_acceptance_fixtures import MailServer, ModelServer, install_mail_manifest, serving


CORPUS = ROOT / "docs/_shared/contracts/retrieval-program.corpus.json"
PROGRAMS = "/retrieval/programs"


def replace_refs(value, refs):
    if isinstance(value, str):
        return refs.get(value, value)
    if isinstance(value, list):
        return [replace_refs(item, refs) for item in value]
    if isinstance(value, dict):
        return {key: replace_refs(item, refs) for key, item in value.items()}
    return value


def compare(actual, expected, path):
    if isinstance(expected, dict):
        if not isinstance(actual, dict):
            raise RuntimeError(f"{path} 应为对象")
        for key, value in expected.items():
            if key not in actual:
                raise RuntimeError(f"{path}.{key} 缺失")
            compare(actual[key], value, f"{path}.{key}")
    elif isinstance(expected, list):
        if not isinstance(actual, list) or len(actual) != len(expected):
            raise RuntimeError(f"{path} 的数组长度与语料不同")
        for index, (observed, wanted) in enumerate(zip(actual, expected, strict=True)):
            compare(observed, wanted, f"{path}[{index}]")
    elif path.endswith((".score", ".contribution")):
        if not isinstance(actual, (int, float)) or not math.isclose(
            actual, expected, rel_tol=0, abs_tol=1e-9
        ):
            raise RuntimeError(f"{path} 实际为 {actual}，语料为 {expected}")
    elif actual != expected:
        raise RuntimeError(f"{path} 实际为 {actual}，语料为 {expected}")


class RetrievalJourney(Journey):
    sink = None
    agent_sink = None
    agent = None
    model = None
    provider = None
    profile = None
    mail_source = None
    mail_enabled = False
    configured = ()

    def admit(self):
        db = urlsplit(self.env["DATABASE_URL"])
        if db.hostname not in {"127.0.0.1", "::1", "localhost"} or db.username != "inkcre_core":
            raise RuntimeError("验收需要本工作树独占的环回开发数据库")
        check = subprocess.run(
            [str(self.args.binary), "db-check"], env=self.env,
            capture_output=True, text=True, timeout=60,
        )
        if check.returncode or json.loads(check.stdout).get("environment") != "development":
            raise RuntimeError("数据库未通过开发环境准入")
        if self.sql("SELECT rolsuper FROM pg_roles WHERE rolname=current_user;") != "f":
            raise RuntimeError("验收需要非超级用户数据库连接")

    def sql(self, sql, **variables):
        db = urlsplit(self.env["DATABASE_URL"])
        command = [
            str(self.args.psql), "-XqAt", "--no-password", "-v", "ON_ERROR_STOP=1",
            "-h", db.hostname, "-p", str(db.port or 5432), "-U", db.username,
            "-d", unquote(db.path[1:]),
        ]
        for name, value in variables.items():
            command.extend(["-v", f"{name}={value}"])
        result = subprocess.run(
            command, input=sql, env={**self.env, "PGPASSWORD": unquote(db.password or "")},
            capture_output=True, text=True, timeout=20,
        )
        if result.returncode:
            raise RuntimeError(f"准备或清理检索夹具失败：{result.stderr.strip()}")
        return result.stdout.strip()

    def make_text(self, text):
        block = self.request("POST", "/api/v1/blocks",
                             {"resolver": "core.text.v1", "content": text}, expected=201)
        self.blocks.append(block["id"])
        return block["id"]

    def make_relation(self, left, right, content):
        relation = self.request("POST", "/api/v1/relations", {
            "from_": left, "to_": right, "content": content,
        }, expected=201)
        self.relations.append(relation["id"])
        return relation["id"]

    def build_graph(self, topology):
        refs = {}
        blocks = {}
        for alias in topology["blocks"]:
            blocks[alias] = self.make_text(alias)
            refs[f"block:{alias}"] = f"block:{blocks[alias]}"
        for edge in topology["relations"]:
            id_ = self.make_relation(blocks[edge["from"]], blocks[edge["to"]], edge["content"])
            refs[f"relation:{edge['alias']}"] = f"relation:{id_}"
        if self.blocks != sorted(self.blocks) or self.relations != sorted(self.relations):
            raise RuntimeError("语料要求 Block 和 Relation ID 分别按创建顺序递增")
        return refs

    def reject_program(self, program, code):
        request = Request(
            self.base + PROGRAMS, data=json.dumps({"program": program}).encode(),
            headers={"Authorization": f"Bearer {self.token}", "Content-Type": "application/json"},
            method="POST",
        )
        try:
            with urlopen(request, timeout=40):
                raise RuntimeError("非法程序意外执行成功")
        except HTTPError as error:
            if error.code != 422:
                raise RuntimeError(f"非法程序返回 HTTP {error.code}，预期 422") from None
            compare(json.load(error), {"error": {"code": code}}, "error_response")

    def check_mcp(self, program, expected, model_server, mail_server):
        pat = str(uuid.uuid4())
        sink = self.request("POST", "/api/v1/sinks", {"type": "core.mcp.v1", "config": {"pat": pat}},
                            expected=201)
        self.sink = sink["id"]
        self.request("POST", f"/api/v1/sinks/{self.sink}/enable")

        def rpc(method, params=None, *, expect_error=False):
            request = Request(
                f"{self.base}/sinks/{self.sink}/mcp",
                data=json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).encode(),
                headers={"Authorization": f"Bearer {pat}", "Content-Type": "application/json"},
            )
            with urlopen(request, timeout=40) as response:
                result = json.load(response)["result"]
            if bool(result.get("isError")) != expect_error:
                raise RuntimeError(f"MCP {method} 返回非预期执行状态：{result.get('structuredContent')}")
            return result

        def query(arguments, *, expect_error=False):
            return rpc("tools/call", {"name": "query", "arguments": arguments},
                       expect_error=expect_error)["structuredContent"]

        tools = {tool["name"]: tool for tool in rpc("tools/list")["tools"]}
        if "features" not in tools["query"]["inputSchema"]["properties"] or "modes" in tools["query"]["inputSchema"]["properties"]:
            raise RuntimeError("MCP query 未迁移到 features")
        for name in ("query", "run_retrieval_program"):
            compare(tools[name]["annotations"], {"readOnlyHint": True, "openWorldHint": True},
                    f"mcp.annotations.{name}")
        executed = rpc("tools/call", {"name": "run_retrieval_program", "arguments": {"program": program}})
        compare(executed["structuredContent"], expected, "mcp.program")
        text = str(uuid.uuid4())
        filters = {"resolver": {"eq": "core.text.v1"}}
        arguments = {"query": text, "features": ["lexical"], "filters": filters}
        invalid_queries = {
            "legacy": {"query": text, "modes": ["lexical"]},
            "legacy_and_features": {**arguments, "modes": ["lexical"]},
            "missing_features": {"query": text},
            "scopes_max": {**arguments, "source_scopes": [{"block": 1}] * 5},
            "unknown": {**arguments, "feature": "lexical"},
            "scope_unknown": {**arguments, "source_scopes": [{"block": 1, "extra": True}]},
            "scope_type": {**arguments, "source_scopes": [{"block": "1"}]},
            "scope_options": {**arguments, "source_scopes": [{"block": 1, "options": []}]},
            "include_type": {**arguments, "include_info_base": 1},
            "query_type": {"query": 1, "filters": filters},
            "cursor_type": {"cursor": 1, "filters": filters},
            "whitespace_query": {**arguments, "query": "  "},
            "null_filter": {**arguments, "filters": {"resolver": None}},
            "null_option": {**arguments, "include_info_base": None},
            "blank_condition": {"filters": {"resolver": {"eq": "  "}}},
        }
        for case, invalid in invalid_queries.items():
            compare(query(invalid, expect_error=True), {"error": {"code": "invalid_arguments"}},
                    f"mcp.query.{case}")
        internal = query({"filters": {"resolver": {"eq": "core.text.v1\0"}}}, expect_error=True)
        compare(internal, {"error": {"code": "failed"}}, "mcp.query.internal_error")
        invalid_program = rpc("tools/call", {
            "name": "run_retrieval_program", "arguments": {"program": program, "extra": True},
        }, expect_error=True)
        compare(invalid_program["structuredContent"], {"error": {"code": "invalid_arguments"}},
                "mcp.program.validation")
        empty = query(arguments)
        compare(empty, {"results": [], "errors": []}, "mcp.query.empty")
        coverage = empty.get("lexical_index_coverage")
        if not isinstance(coverage, dict) or not all(isinstance(coverage.get(k), bool) for k in ("missing", "stale")):
            raise RuntimeError("MCP 空词法查询缺少覆盖信息")
        block = self.make_text(text)
        entity = f"block:{block}"
        target = self.make_text("Reading target")
        representations = [block, *(self.make_text(text) for _ in range(8))]
        for rep in representations:
            self.make_relation(target, rep, "core.representation.original")
        self.index_lexical()
        def lexical(id_):
            return {
                "kind": "feature", "feature": "lexical", "rank": 1,
                "evidence": {"kind": "label_substring", "entity": f"block:{id_}"},
            }
        grouped = {"query": f"  {text}  ", "features": ["lexical"], "limit": 1}
        target_items = [{
            "entity": f"block:{target}", "label": "text <Reading target>", "score": 1 / 61,
            "reasons": [lexical(rep) for rep in representations[:8]],
        }]
        compare(query(grouped), {"errors": [], "results": target_items}, "mcp.query.grouped")
        compare(query({**grouped, "filters": {}}), {"errors": [], "results": target_items},
                "mcp.query.empty_filter")
        filtered = {**arguments, "limit": 1}
        lexical_items = [{"entity": entity, "score": 1 / 61, "reasons": [lexical(block)]}]
        compare(query(filtered), {"errors": [], "results": lexical_items}, "mcp.query.filtered")
        missing = {"feature": "semantic", "code": "unavailable", "message": "Feature retrieval unavailable"}
        semantic = {"query": text, "features": ["semantic"]}
        compare(query(semantic), {"results": [], "errors": [missing]}, "mcp.query.all_unavailable")
        combined = {**filtered, "query": f"  {text}  ", "features": ["lexical", "semantic"]}
        compare(query(combined), {"results": lexical_items, "errors": [missing]},
                "mcp.query.partial_unavailable")
        self.install_model(model_server.url, block)
        fused = [{
            "entity": entity, "label": f"text <{text}>", "score": 2 / 61,
            "reasons": [lexical(block), {
                "kind": "feature", "feature": "semantic", "rank": 1,
                "profile": self.profile, "score": 1.0,
            }],
        }]
        compare(query(combined), {"errors": [], "results": fused}, "mcp.query.fused")
        semantic_items = [{**fused[0], "score": 1 / 61, "reasons": fused[0]["reasons"][1:]}]
        compare(query(semantic), {"errors": [], "results": semantic_items}, "mcp.query.semantic_labels")
        compare(model_server.embeddings[-1], [text], "mcp.query.trimmed_embedding_input")
        self.observations.append("MCP 严格校验、词法空覆盖、读取目标归并、过滤后语义与词法融合")
        self.check_sources(query, target, mail_server)
        model_server.fail_embeddings = True
        failed = {"feature": "semantic", "code": "failed", "message": "Feature retrieval failed"}
        compare(query(semantic), {"results": [], "errors": [failed]}, "mcp.query.all_failed")
        compare(query(combined), {"results": lexical_items, "errors": [failed]}, "mcp.query.partial_failed")
        self.check_agent(model_server, "failed features", {
            "failed": ("retrieve", semantic, {"status": "failed", "items": [], "errors": [failed]}),
            "partial": ("retrieve", combined, {"status": "found", "items": lexical_items, "errors": [failed]}),
        })
        model_server.fail_embeddings = False
        self.check_agent(model_server, "successful retrieval", {
            "program": ("run_retrieval_program", {"program": program}, expected),
            "grouped": ("retrieve", grouped, {"status": "found", "items": target_items}),
            "fused": ("retrieve", combined, {"status": "found", "items": fused}),
            "empty": ("retrieve", {**grouped, "query": str(uuid.uuid4())},
                      {"status": "not_found", "items": []}),
            "invalid": ("retrieve", {**grouped, "features": None}, {"error": "invalid_arguments"}),
        })
        self.observations.append("MCP 和 Agent 特征错误隔离，Agent 实际执行两种检索工具")

    def business_snapshot(self):
        return self.sql("""
            SELECT md5(jsonb_build_array(
                (SELECT jsonb_agg(b ORDER BY id) FROM inkcre.blocks b),
                (SELECT jsonb_agg(r ORDER BY id) FROM inkcre.relations r),
                (SELECT jsonb_agg(l ORDER BY block) FROM inkcre.block_lexical_records l),
                (SELECT jsonb_agg(b ORDER BY block, profile) FROM inkcre.block_embeddings b),
                (SELECT jsonb_agg(r ORDER BY relation, profile) FROM inkcre.relation_embeddings r)
            )::text);
        """)

    def install_model(self, url, block):
        case = f"retrieval-acceptance-{self.peer}"
        self.provider = int(self.sql("""
            INSERT INTO inkcre.ai_providers(name, dialect, config)
            VALUES (:'name', 'core.openai-compatible.v1', jsonb_build_object(
                'base_url', :'url', 'api_key', 'fixture-only')) RETURNING id;
        """, name=case, url=url))
        capabilities = [
            {"type": "chat", "input_modalities": ["text"], "output_modalities": ["text"],
             "features": ["tool_calling"]},
            {"type": "embedding", "input_modalities": ["text"], "output_modalities": ["vector"]},
        ]
        self.model = int(self.sql("""
            INSERT INTO inkcre.ai_models(provider, native_model_id, capabilities)
            VALUES (:'provider', :'name', :'capabilities'::jsonb) RETURNING id;
        """, provider=self.provider, name=case, capabilities=json.dumps(capabilities)))
        self.profile = int(self.sql("""
            INSERT INTO inkcre.embedding_profiles(name, ai_model, dimensions)
            VALUES (:'name', :'model', 3) RETURNING id;
        """, name=case, model=self.model))
        self.sql("""
            INSERT INTO inkcre.block_embeddings(block, profile, embedding)
            VALUES (:'block', :'profile', '[1,0,0]');
        """, block=block, profile=self.profile)
        self.put_config("semantic_retrieval", "core.semantic_retrieval.config.v1",
                        {"default_profile": self.profile})

    def put_config(self, key, schema, value):
        self.request("GET", f"/configs/{key}", expected=404)
        self.request("PUT", f"/configs/{key}", {"schema": schema, "value": value}, expected=201)
        self.configured += (key,)

    def check_sources(self, query, target, server):
        self.request("POST", "/extensions/inkcre/mail/selection",
                     {"distribution": "rust_stdio", "version": "0.1.0"})
        self.request("POST", "/extensions/inkcre/mail/enable")
        self.mail_enabled = True
        source = self.request("POST", "/sources", {
            "type": "extensions.mail.source.Source", "config": {"parameters": {
                "host": "127.0.0.1", "port": server.server_address[1], "security": "plain",
                "username": "fixture", "password": "fixture-only",
            }},
        }, expected=201)
        self.mail_source = source["id"]
        anchor = self.request("POST", f"/sources/{self.mail_source}/anchor")["id"]
        self.blocks.append(anchor)
        before = self.business_snapshot()
        missing = target + 1_000_000
        arguments = {"query": "  fixture search  ", "features": ["lexical"], "limit": 1,
                     "include_info_base": False}
        result = query({**arguments, "source_scopes": [
            {"block": anchor, "options": {"mailbox": "INBOX"}},
            {"block": target}, {"block": missing}, {"block": anchor, "options": {"mailbox": 1}},
        ]})
        compare(result, {"results": [], "errors": [], "source_results": [
            {"source": f"block:{anchor}", "scope": "INBOX", "coverage": "partial", "hits": [{
                "locator": {"mailbox": "INBOX", "uid_validity": 73, "uid": 2},
                "label": "Match in Mail", "excerpt": "Reader <reader@example.org>",
            }]},
            {"source": f"block:{target}", "error": {"code": "unavailable"}},
            {"source": f"block:{missing}", "error": {"code": "not_found"}},
            {"source": f"block:{anchor}", "error": {"code": "invalid_arguments"}},
        ]}, "mcp.source.only")
        failure = query({**arguments, "query": "fail", "source_scopes": [{"block": anchor}]})
        compare(failure, {"results": [], "errors": [], "source_results": [
            {"source": f"block:{anchor}", "error": {"code": "unavailable"}},
        ]}, "mcp.source.operation_failure")
        unicode_query = query({**arguments, "query": "  郵件  ", "source_scopes": [{"block": anchor}]})
        compare(unicode_query, {"results": [], "errors": [], "source_results": [
            {"source": f"block:{anchor}", "scope": "INBOX", "coverage": "complete", "hits": []},
        ]}, "mcp.source.utf8")
        if not any(c.startswith(b"EXAMINE ") for c in server.commands) or any(
            c.startswith((b"SELECT ", b"UID STORE ")) for c in server.commands
        ):
            raise RuntimeError("实时 IMAP 检索未保持只读")
        compare(self.business_snapshot(), before, "mcp.source.read_only")
        self.observations.append("MCP 仅 Source 查询经 Mail 扩展执行真实环回 IMAP，校验定位符及失败状态")

    def check_agent(self, server, query, calls):
        if self.agent is None:
            agent = self.request("POST", "/agents", {
                "name": f"Retrieval acceptance {self.peer}", "system_prompt": "Run the fixture tools.",
                "model": self.model, "tools": ["retrieve", "run_retrieval_program", "submit_query_result"],
                "max_model_calls_per_turn": 3,
            }, expected=201)
            self.agent = agent["id"]
            sink = self.request("POST", "/sinks", {"type": "core.agent-query.v1",
                                                  "config": {"agent": self.agent}}, expected=201)
            self.agent_sink = sink["id"]
            self.request("POST", f"/sinks/{self.agent_sink}/enable")
        server.agent_calls = {id_: (name, arguments) for id_, (name, arguments, _) in calls.items()}
        server.agent_replies.clear()
        job = self.request("POST", f"/sinks/{self.agent_sink}/query", {"query": query}, expected=202)
        saved = self.wait_job(job)
        compare(saved["state"], {"result": {"answer": "验收完成"}}, "agent.job")
        for id_, (_, _, expected) in calls.items():
            compare(server.agent_replies[id_],
                    {"is_error": "error" in expected, "content": expected}, f"agent.{id_}")

    def check_decisions(self, server, scenarios):
        self.put_config("retrieval", "core.retrieval.v1", {"decision_model": str(self.model)})
        def execute(name, **properties):
            original = next(s["program"] for s in scenarios if s["name"] == name)
            seed, propagation = original["steps"]
            program = {**original, "steps": [seed, {
                **propagation, "decision": "model", "query": "  fixture query  ", **properties,
            }]}
            return self.request("POST", PROGRAMS, {"program": program})

        isolated = execute("isolated_seed_not_found")
        compare(isolated["steps"][-1], {"decision": "model", "model_calls": 0, "deterministic": True},
                "decision.configured_zero_calls")
        if server.decisions:
            raise RuntimeError("无可用边时调用了决策模型")
        result = execute("propagate_outgoing_single_seed")
        compare(result, {"status": "not_found", "items": [], "deterministic": False},
                "decision.stop")
        compare(result["steps"][-1], {"decision": "model", "model_calls": 1, "deterministic": False},
                "decision.stop.step")
        server.decision = {"weights": [], "stop": "invalid"}
        result = execute("propagate_outgoing_single_seed", max_model_calls=1)
        scenario = next(s for s in scenarios if s["name"] == "propagate_outgoing_single_seed")
        compare(result["items"], scenario["assert"]["items"], "decision.invalid.rules_result")
        compare(result["steps"][-1], {"decision": "rules_fallback", "model_calls": 1, "deterministic": True},
                "decision.invalid")
        self.observations.append("模型已配置零调用、有效 stop、非法结果和调用预算回退")

    def check_propagation_bounds(self, server):
        parent, near, far = (self.make_text(f"Fanout {name}") for name in ("parent", "near", "far"))
        edges = [self.make_relation(parent, near, "fixture") for _ in range(16)]
        edges.append(self.make_relation(parent, far, "fixture"))
        left, right = (self.make_text(f"Similarity {name}") for name in ("left", "right"))
        similar = self.make_relation(left, right, "similarity")
        self.sql("""
            INSERT INTO inkcre.relation_embeddings(relation, profile, embedding)
            VALUES (:'relation', :'profile', '[0,1,0]');
        """, relation=similar, profile=self.profile)

        def execute(block, **properties):
            return self.request("POST", PROGRAMS, {"program": {
                "version": 1, "output": "p", "steps": [
                    {"id": "s", "op": "seed", "entities": [f"block:{block}"]},
                    {"id": "p", "op": "propagate", "from": "s", "query": "  fixture query  ",
                     **properties},
                ],
            }})

        before = self.business_snapshot()
        server.decision = {"weights": [{"relation": f"relation:{edges[0]}", "weight": 0.5}], "stop": False}
        overflow = execute(parent, decision="model", direction="out", depth=1, max_edges=16)
        compare(overflow, {"status": "limit_reached", "items": [], "deterministic": True},
                "decision.overflow")
        compare(overflow["steps"][-1], {"model_calls": 0}, "decision.overflow.model_calls")
        full = execute(parent, decision="model", direction="out", depth=1, max_edges=17)
        compare(full, {"status": "found", "deterministic": False, "items": [
            {"entity": f"block:{near}", "score": 0.5 * 15.5 / 17},
            {"entity": f"block:{far}", "score": 0.5 / 17},
        ]}, "decision.all_eligible_edges_in_denominator")
        model_input = json.loads(server.decisions[-1]["messages"][-1]["content"][0]["text"])
        compare(model_input["query"], "fixture query", "decision.trimmed_query")
        compare([candidate["relation"] for candidate in model_input["candidates"]],
                [f"relation:{id_}" for id_ in edges[:16]], "decision.first_sixteen_edges")
        exhausted = execute(parent, decision="model", direction="both", depth=2, max_model_calls=1)
        compare(exhausted["steps"][-1],
                {"decision": "rules_fallback", "model_calls": 1, "deterministic": False},
                "decision.exhausted_after_success")

        fresh = execute(left, similarity=True, profile=self.profile)
        compare(fresh["items"], [{"entity": f"block:{right}", "score": 0.25}], "similarity.fresh")
        compare(fresh["steps"][-1], {"similarity_missing": 0}, "similarity.fresh.step")
        compare(self.business_snapshot(), before, "retrieval.business_read_only")
        self.sql("UPDATE inkcre.blocks SET updated_at=now() + interval '1 second' WHERE id=:'block';",
                 block=right)
        before = self.business_snapshot()
        stale = execute(left, similarity=True, profile=self.profile)
        compare(stale["items"], [{"entity": f"block:{right}", "score": 0.5}], "similarity.stale")
        compare(stale["steps"][-1], {"similarity_missing": 2}, "similarity.same_edge_two_layers")
        compare(self.business_snapshot(), before, "retrieval.no_projection_repair")
        self.observations.append("17 条可用边的分母、预算触顶、重复边相似度与业务表只读")

    def index_lexical(self):
        job = self.request("POST", "/api/v1/jobs", {
            "type": "core.feature_retrieval.lexical.maintain.v1", "parameters": {},
        }, expected=201)
        saved = self.wait_job(job)
        if saved["state"]["indexed"] < 1:
            raise RuntimeError("词法维护未写入投影")

    def wait_job(self, job):
        self.jobs.append(job["id"])
        path = f"/api/v1/jobs/{job['id']}"
        deadline = time.monotonic() + 40
        while time.monotonic() < deadline:
            saved = self.request("GET", path)
            if saved["status"] not in ("pending", "running"):
                if saved["status"] == "finished":
                    return saved
                raise RuntimeError(f"任务 {job['type']} 未成功：{saved['status']} {saved.get('state')}")
            time.sleep(0.1)
        raise RuntimeError(f"等待任务 {job['type']} 超时")

    def check_discovery(self):
        document = self.request("GET", "/openapi.json", token=False)
        responses = document["paths"]["/retrieval/programs"]["post"]["responses"]
        if not all(
            isinstance(responses[status]["content"]["application/json"]["schema"], dict)
            for status in ("200", "422")
        ):
            raise RuntimeError("OpenAPI 缺少检索程序响应合同")
        tool = self.request("GET", "/api/v1/agent-tools/run_retrieval_program")
        compare(tool, {"id": "run_retrieval_program"}, "agent.program_tool")
        self.observations.append("HTTP OpenAPI 与 Agent 工具发现")

    def run(self):
        self.admit()
        self.env.pop("INKCRE_NO_WORKER", None)
        self.env["INKCRE_EXTENSION_MANIFESTS"] = str(install_mail_manifest(
            self.directory, self.args.mail_binary,
        ))
        self.start()
        self.check_discovery()
        corpus = json.loads(CORPUS.read_text())
        refs = self.build_graph(corpus["topology"])
        scenarios = replace_refs(corpus["scenarios"], refs)
        for scenario in scenarios:
            actual = self.request("POST", PROGRAMS, {"program": scenario["program"]})
            compare(actual, scenario["assert"], scenario["name"])
            compare(actual, {"deterministic": True}, scenario["name"])
            for step in actual["steps"]:
                if ("deterministic" in step) != (step["op"] == "propagate"):
                    raise RuntimeError(f"{scenario['name']} 的步骤错误地序列化 deterministic")
            self.observations.append(scenario["name"])
        for scenario in replace_refs(corpus["invalid"], refs):
            try:
                self.reject_program(scenario["program"], scenario["assert"]["error"])
            except RuntimeError as error:
                raise RuntimeError(f"{scenario['name']}: {error}") from None
            self.observations.append(scenario["name"])
        self.reject_program({"steps": [], "output": 1}, "invalid_arguments")
        weighted = next(s for s in scenarios if s["name"] == "relation_weights_and_seed_rank")
        with serving(ModelServer()) as model_server, serving(MailServer()) as mail_server:
            self.check_mcp(weighted["program"], weighted["assert"], model_server, mail_server)
            self.check_decisions(model_server, scenarios)
            self.check_propagation_bounds(model_server)

    def cleanup(self):
        errors = []
        operations = []
        for sink in (self.sink, self.agent_sink):
            if sink is not None:
                path = f"/api/v1/sinks/{sink}"
                operations += [("POST", f"{path}/disable", 200), ("DELETE", path, 204)]
        if self.agent is not None:
            operations.append(("DELETE", f"/agents/{self.agent}", 204))
        operations += [("DELETE", f"/configs/{key}", 204) for key in self.configured]
        if self.mail_source is not None:
            operations.append(("DELETE", f"/sources/{self.mail_source}", 204))
        if self.mail_enabled:
            operations += [("POST", "/extensions/inkcre/mail/disable", 200),
                           ("DELETE", "/extensions/inkcre/mail/selection", 200)]
        for method, path, expected in operations:
            try:
                self.request(method, path, expected=expected)
            except (RuntimeError, OSError) as error:
                errors.append(str(error))
        try:
            if self.profile is not None:
                self.sql("""
                    DELETE FROM inkcre.block_embeddings WHERE profile=:'profile';
                    DELETE FROM inkcre.relation_embeddings WHERE profile=:'profile';
                    DELETE FROM inkcre.embedding_profiles WHERE id=:'profile';
                """, profile=self.profile)
            if self.model is not None:
                self.sql("DELETE FROM inkcre.ai_models WHERE id=:'model';", model=self.model)
            if self.provider is not None:
                self.sql("DELETE FROM inkcre.ai_providers WHERE id=:'provider';", provider=self.provider)
        except (RuntimeError, OSError) as error:
            errors.append(str(error))
        finally:
            super().cleanup()
        if errors:
            raise RuntimeError("部分检索夹具未清理：" + "；".join(errors))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config-json", type=Path, help="独占开发库的私密配置")
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/inkcre")
    parser.add_argument("--mail-binary", type=Path, help="构建出的 inkcre-mail-extension，缺省取相邻文件")
    parser.add_argument("--psql", default="psql", help="连接本机验收库的 PostgreSQL 客户端")
    args = parser.parse_args()
    args.binary = args.binary.resolve(strict=True)
    args.mail_binary = (args.mail_binary or args.binary.with_name("inkcre-mail-extension")).resolve(strict=True)
    runtime = ROOT / ".runtime/acceptance"
    runtime.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=runtime) as directory:
        journey = RetrievalJourney(args, Path(directory))
        failure = None
        try:
            journey.run()
        except (RuntimeError, KeyError, OSError, ValueError, subprocess.SubprocessError) as error:
            failure = error
        finally:
            try:
                journey.cleanup()
            except (RuntimeError, OSError) as error:
                failure = error if failure is None else RuntimeError(f"{failure}；{error}")
        if failure:
            shutil.copy2(Path(directory) / "app.log", runtime / "retrieval-program-failure.log")
        print(json.dumps({"ok": failure is None, "observations": journey.observations,
                          "error": str(failure) if failure else None}, ensure_ascii=False))
        return int(failure is not None)


if __name__ == "__main__":
    raise SystemExit(main())
