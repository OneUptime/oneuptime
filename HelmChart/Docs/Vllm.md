### vLLM Ops

The chart can run an opt-in [vLLM](https://docs.vllm.ai) server (`vllm.enabled: true`) that serves local models over an OpenAI-compatible API for OneUptime's AI features. See the chart's [Local AI with vLLM](../Public/oneuptime/docs/ai-vllm.md) guide for enabling and connecting it. This page covers day-2 operations. Commands below assume the release is named `oneuptime` and installed in the `default` namespace.

### Global provider auto-registration

With `vllm.globalProvider.enabled: true` (the default), every OneUptime startup declaratively syncs a Global LLM Provider row pointing at the in-cluster vLLM service — visible in the dashboard under Project Settings > AI > LLM Providers ("Global LLM Providers" table). Lifecycle semantics:

- Enabling vLLM registers/updates the provider at the next deploy or pod restart.
- Disabling `vllm.globalProvider.enabled` (or `vllm.enabled`) removes it at the next deploy.
- Manual edits to the env-managed fields of the auto-registered provider (name, description, type, model, base URL, API key) are overwritten at the next startup; other fields, such as cost per million tokens, are left alone. Create your own provider for hand-managed configuration (it will not be touched).
- Project-specific LLM Providers always take precedence over the global one; AI fix tasks fall back to it when a project has no provider of its own.

### Smoke test the endpoint

```bash
kubectl port-forward --namespace default svc/oneuptime-vllm 8000:8000
```

```bash
# List served models (add -H "Authorization: Bearer <vllm.apiKey>" if you set an API key)
curl http://localhost:8000/v1/models

# Test a completion
curl http://localhost:8000/v1/chat/completions \
  -H "Content-Type: application/json" \
  -d '{"model": "Qwen/Qwen2.5-1.5B-Instruct", "messages": [{"role": "user", "content": "Say hello"}]}'
```

The `model` field must match `vllm.servedModelName` (or the full HuggingFace id from `vllm.model` if unset).

### Watch the model load

The pod is `Running` but not `Ready` while the model downloads and loads (the startup probe allows ~40 minutes). Follow progress with:

```bash
kubectl logs --namespace default oneuptime-vllm-0 -f
```

If the pod stays `Pending`, check the scheduling events with `kubectl describe pod --namespace default oneuptime-vllm-0`:

- `Insufficient nvidia.com/gpu` — no node can satisfy the GPU request. Check that GPU nodes exist, the NVIDIA device plugin (or GPU Operator) is installed, and `vllm.nodeSelector`/`vllm.tolerations` match your GPU nodes.
- `pod has unbound immediate PersistentVolumeClaims` — the `data-oneuptime-vllm-0` cache PVC cannot bind, typically because the cluster has no default StorageClass. Set `vllm.persistence.storageClass` (or `global.storageClass`) to an existing StorageClass, or set `vllm.persistence.enabled: false` to fall back to a node-disk emptyDir.

### Change the served model

Set `vllm.model` (and optionally `vllm.servedModelName`) and run `helm upgrade`. The pod restarts and downloads the new model into the same cache volume. Remember to update the Model Name in the OneUptime LLM Provider settings to match.

If you switch to a different model **family**, also update `vllm.toolCalling.parser` to the matching `--tool-call-parser` (see the next section) — the parser is model-family specific, and a mismatch breaks the copilot's tool calls.

For gated models (e.g. `meta-llama/*`), set a HuggingFace token:

```yaml
vllm:
  huggingFace:
    token: hf_xxx
    # or reference a secret you manage:
    # existingSecret:
    #   name: my-hf-secret
    #   key: token
```

### Tool / function calling (required for the AI copilot)

OneUptime's AI features — the **Ask AI** copilot and **AI Agents** — work by having the model call tools (OpenAI-style function calling) to run real queries against your data. vLLM only accepts those requests when it is started with tool calling enabled, so the chart turns it on by default:

```yaml
vllm:
  toolCalling:
    enabled: true
    parser: hermes        # matches the default Qwen2.5 model
    chatTemplate: ""      # optional --chat-template; empty uses the model's built-in one
```

This renders `--enable-auto-tool-choice --tool-call-parser=<parser>` onto `vllm serve`. **The parser is model-family specific.** Pick the value that matches your model from the [vLLM tool-calling docs](https://docs.vllm.ai/en/latest/features/tool_calling.html) — for example:

| Model family | `parser` |
| --- | --- |
| Qwen2.5 / Qwen2 (default) | `hermes` |
| Llama 3.1 / 3.2 | `llama3_json` (or `pythonic` for 3.2) |
| Mistral / Mixtral | `mistral` |

Some models need a tool-aware chat template; set `vllm.toolCalling.chatTemplate` to a path inside the image, a mounted file, or an inline template if the model's built-in one doesn't emit tool calls.

### Troubleshooting the AI copilot

When the copilot shows an error like `OpenAICompatible API error: ...`, the message is passed straight through from vLLM:

- **`{"detail":"Not Found"}`** — the request reached the server but not a valid route. The base URL is missing the `/v1` path (or has a stray trailing slash). The chart's auto-registered provider already uses `.../v1`; if you configured the provider manually in the dashboard, set the Base URL to `http://<host>:8000/v1`. (OneUptime also normalizes a `/v1`-less base URL, so upgrade the server if you still hit this.)
- **`"auto" tool choice requires --enable-auto-tool-choice and --tool-call-parser to be set` (HTTP 400)** — tool calling is off on the vLLM server. Ensure `vllm.toolCalling.enabled: true` (the default) and that `vllm.toolCalling.parser` matches your model, then `helm upgrade` and wait for the pod to restart.
- **`the model's context length is only N tokens` (HTTP 400)** — the request did not fit `--max-model-len`. Investigations and the copilot recover from this on their own: they elide their oldest tool results and retry, so a long run keeps going on a smaller window. The error only surfaces when even the newest results do not fit. The first request alone (tool definitions plus the system prompt) runs to roughly 13–15k tokens, so a window much below 32k leaves little room for evidence; raise `--max-model-len` if your GPU can hold it.

### Fix startup OOM on small GPUs

vLLM allocates the KV cache for the model's full context window at startup. If the pod crash-loops with a CUDA out-of-memory error, cap the context length or reduce the GPU memory fraction:

```yaml
vllm:
  extraArgs:
    - "--max-model-len=8192"
    - "--gpu-memory-utilization=0.85"
```

### Reclaim or resize the model cache

Each replica has its own PVC (named `data-oneuptime-vllm-<ordinal>`) holding model weights and compile caches. It is safe to delete when the pod is gone — weights re-download on next start:

```bash
kubectl delete pvc --namespace default data-oneuptime-vllm-0
```

Kubernetes forbids changing a StatefulSet's `volumeClaimTemplates`, so once installed the chart keeps the StatefulSet's volume template as it was: the storage class and size its PVCs were created with. To resize, raise `vllm.persistence.size` and run `helm upgrade`. A hook that runs before the upgrade applies anything grows each replica's PVC in place, which the storage class allows when it has `allowVolumeExpansion: true`; when it does not, the upgrade stops before changing anything, and the hook's log says what to do. A size below the current one is ignored, and the install notes say so. Changing `global.storageClass` or `vllm.persistence.storageClass` leaves the existing PVCs on the class they have. With Argo CD (`gitops: argocd`), a hook does the same before the sync applies anything (see [Growing a data volume](../Public/oneuptime/docs/databases.md#growing-a-data-volume)).

Turning `vllm.persistence.enabled` on or off after install still changes the template, so delete the StatefulSet alone first, which leaves its pods and PVCs running, then upgrade. With `gitops: argocd`, the hook does this for you.

```bash
kubectl delete statefulset --namespace default oneuptime-vllm --cascade=orphan
helm upgrade ...
```

To move the cache to a smaller volume, to another storage class, or to a bigger volume where the storage class cannot grow the one it has, do the same, and delete each replica's PVC once its pod is gone: the weights download again on the next start.

Also note that rotating `vllm.apiKey` or `vllm.huggingFace.token` via `helm upgrade` restarts the pods automatically (the pod template carries a checksum of the chart-managed secret), but rotating a key inside an externally managed secret (`existingApiKeySecret`/`huggingFace.existingSecret`) does not — run `kubectl rollout restart statefulset oneuptime-vllm` after rotating those.

### Read the API key

If `vllm.apiKey` was set (and no existing secret referenced), it is stored in a chart-managed secret:

```bash
echo $(kubectl get secret --namespace default oneuptime-vllm -o jsonpath="{.data.api-key}" | base64 -d)
```
