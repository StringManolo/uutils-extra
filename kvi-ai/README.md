#### Deploy Status
[![Netlify Status](https://api.netlify.com/api/v1/badges/36ebb7db-999e-48c9-86bd-634c70241f6f/deploy-status)](https://app.netlify.com/projects/kvi-ai/deploys)

#### API test
```bash
root@kyanite:~ # curl -sS -X POST \
>   'https://kvi-ai.netlify.app/.netlify/functions/completion' \
>   -H 'Content-Type: application/json' \
>   -H 'Authorization: Bearer ***-****-**' \
>   -d '{
>     "messages": [
>       {
>         "role": "user",
>         "content": "fn hello() {"
>       }
>     ]
>   }'
{"id":"kvi-cb2afb83-8fee-4b24-9438-50e3efcffe78","object":"chat.completion","created":1796071334,"model":"kvi-ai","provider_model":"groq:qwen/qwen3.8-27b","choices":[{"index":0,"message":{"role":"assistant","content":"println!(\"Hello, world!\");\n}"},"finish_reason":"stop"}]}
```
