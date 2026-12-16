#!/usr/bin/env python3
"""在独占开发库上显式验收检索程序合同及 MCP 入口。"""

import argparse
import json
import math
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
from urllib.error import HTTPError
from urllib.parse import urlsplit
from urllib.request import Request, urlopen
import uuid

from acceptance import Journey, ROOT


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

    def admit(self):
        if urlsplit(self.env["DATABASE_URL"]).hostname not in {"127.0.0.1", "::1", "localhost"}:
            raise RuntimeError("验收需要本工作树独占的环回开发数据库")
        check = subprocess.run(
            [str(self.args.binary), "db-check"], env=self.env,
            capture_output=True, text=True, timeout=60,
        )
        if check.returncode or json.loads(check.stdout).get("environment") != "development":
            raise RuntimeError("数据库未通过开发环境准入")

    def build_graph(self, topology):
        refs = {}
        for alias in topology["blocks"]:
            block = self.request("POST", "/api/v1/blocks",
                                 {"resolver": "core.text.v1", "content": alias}, expected=201)
            self.blocks.append(block["id"])
            refs[f"block:{alias}"] = f"block:{block['id']}"
        for edge in topology["relations"]:
            relation = self.request(
                "POST", "/api/v1/relations",
                {"from_": int(refs[f"block:{edge['from']}"].split(":")[1]),
                 "to_": int(refs[f"block:{edge['to']}"].split(":")[1]),
                 "content": edge["content"]}, expected=201,
            )
            self.relations.append(relation["id"])
            refs[f"relation:{edge['alias']}"] = f"relation:{relation['id']}"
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

    def check_mcp(self, program, expected):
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
                raise RuntimeError(f"MCP {method} 返回非预期执行状态")
            return result

        def query(arguments, *, expect_error=False):
            return rpc("tools/call", {"name": "query", "arguments": arguments},
                       expect_error=expect_error)["structuredContent"]

        tools = {tool["name"]: tool for tool in rpc("tools/list")["tools"]}
        if "features" not in tools["query"]["inputSchema"]["properties"] or "modes" in tools["query"]["inputSchema"]["properties"]:
            raise RuntimeError("MCP query 未迁移到 features")
        if not tools["run_retrieval_program"]["annotations"]["readOnlyHint"]:
            raise RuntimeError("MCP 检索程序缺少只读声明")
        executed = rpc("tools/call", {"name": "run_retrieval_program", "arguments": {"program": program}})
        compare(executed["structuredContent"], expected, "mcp.program")
        text = str(uuid.uuid4())
        filters = {"resolver": {"eq": "core.text.v1"}}
        invalid = query({"query": text, "modes": ["lexical"]}, expect_error=True)
        compare(invalid, {"error": {"code": "invalid_arguments"}}, "mcp.query.modes")
        invalid = query({"query": text}, expect_error=True)
        compare(invalid, {"error": {"code": "invalid_arguments"}}, "mcp.query.missing_features")
        arguments = {"query": text, "features": ["lexical"], "filters": filters}
        empty = query(arguments)
        compare(empty, {"results": [], "errors": []}, "mcp.query.empty")
        coverage = empty.get("lexical_index_coverage")
        if not isinstance(coverage, dict) or not all(isinstance(coverage.get(k), bool) for k in ("missing", "stale")):
            raise RuntimeError("MCP 空词法查询缺少覆盖信息")
        block = self.request("POST", "/api/v1/blocks",
                             {"resolver": "core.text.v1", "content": text}, expected=201)
        self.blocks.append(block["id"])
        entity = f"block:{block['id']}"
        self.index_lexical()
        result = query(arguments)
        compare(result, {"errors": [], "results": [{
            "entity": entity, "score": 1 / 61, "reasons": [{
                "kind": "feature", "feature": "lexical", "rank": 1,
                "evidence": {"entity": entity},
            }],
        }]}, "mcp.query.match")
        if not result["results"][0]["reasons"][0]["evidence"].get("kind"):
            raise RuntimeError("MCP 词法命中缺少表示类型")
        self.observations.append("MCP 工具声明、程序执行、参数拒绝、词法命中和空结果覆盖")

    def index_lexical(self):
        job = self.request("POST", "/api/v1/jobs", {
            "type": "core.feature_retrieval.lexical.maintain.v1", "parameters": {},
        }, expected=201)
        self.jobs.append(job["id"])
        path = f"/api/v1/jobs/{job['id']}"
        deadline = time.monotonic() + 40
        while time.monotonic() < deadline:
            saved = self.request("GET", path)
            if saved["status"] not in ("pending", "running"):
                if saved["status"] == "finished" and saved["state"]["indexed"] >= 1:
                    return
                raise RuntimeError("词法维护未写入投影")
            time.sleep(0.1)
        raise RuntimeError("等待词法维护超时")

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
        self.start()
        self.check_discovery()
        corpus = json.loads(CORPUS.read_text())
        refs = self.build_graph(corpus["topology"])
        scenarios = replace_refs(corpus["scenarios"], refs)
        for scenario in scenarios:
            actual = self.request("POST", PROGRAMS, {"program": scenario["program"]})
            compare(actual, scenario["assert"], scenario["name"])
            compare(actual, {"deterministic": True}, scenario["name"])
            self.observations.append(scenario["name"])
        for scenario in replace_refs(corpus["invalid"], refs):
            try:
                self.reject_program(scenario["program"], scenario["assert"]["error"])
            except RuntimeError as error:
                raise RuntimeError(f"{scenario['name']}: {error}") from None
            self.observations.append(scenario["name"])
        self.reject_program({"steps": [], "output": 1}, "invalid_arguments")
        weighted = next(s for s in scenarios if s["name"] == "relation_weights_and_seed_rank")
        self.check_mcp(weighted["program"], weighted["assert"])

    def cleanup(self):
        try:
            if self.sink is not None:
                path = f"/api/v1/sinks/{self.sink}"
                self.request("POST", f"{path}/disable")
                self.request("DELETE", path, expected=204)
        finally:
            super().cleanup()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config-json", type=Path, help="独占开发库的私密配置")
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/inkcre")
    args = parser.parse_args()
    args.binary = args.binary.resolve(strict=True)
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
