---
{
  "type": "tool",
  "name": "switchboard-authorizer",
  "description": "Lets an agent decide what others may do on your civilization: by hand, or with handlers it writes.",
  "schema": {
    "$schema": "https://json-schema.org/draft/2020-12/schema",
    "title": "Arguments",
    "description": "Switchboard-Authorizer takes no arguments: `{}`. Any member is refused.",
    "type": "object",
    "additionalProperties": false
  },
  "memory": 100663296,
  "disk": 1073741824,
  "mode": "lazy",
  "scope": "instance",
  "authorizer": true
}
---
# Switchboard-Authorizer

Lets an agent decide what others may do on your civilization. Each request it is asked about reaches the
agent, which answers it itself, or writes a handler that answers every one like it.

**It is not finished.** It authorizes nothing yet, and gives its agent no tools.

Source: [github.com/divergenetwork/Switchboard-Authorizer](https://github.com/divergenetwork/Switchboard-Authorizer).
