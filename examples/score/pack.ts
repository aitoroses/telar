export const spec = {
  "format": "telar.spec/1",
  "name": "score",
  "governedBy": "ops",
  "schemas": {
    "chk": {
      "kind": "struct",
      "fields": {
        "votes": {
          "schema": {
            "kind": "array",
            "item": {
              "kind": "boolean"
            },
            "nonEmpty": true
          }
        }
      }
    },
    "ans": {
      "kind": "struct",
      "fields": {
        "text": {
          "schema": {
            "kind": "string",
            "nonEmpty": true
          }
        }
      }
    }
  },
  "classes": {
    "ops": {
      "authorizedRoles": [
        "lead"
      ],
      "requires": [],
      "admitsImpossible": false
    }
  },
  "roles": {
    "lead": {
      "view": "all"
    }
  },
  "checks": {
    "score.majority": {
      "input": "chk",
      "evaluator": "score/evaluator/majority/1"
    }
  },
  "actions": {},
  "messages": {
    "decision": {
      "payload": "ans",
      "template": "{{text}}",
      "ack": {
        "kind": "read",
        "within": 1000,
        "onMiss": [
          {
            "kind": "redeliver"
          }
        ]
      }
    }
  },
  "root": "p",
  "protocols": {
    "p": {
      "states": [
        "start",
        "done"
      ],
      "start": "start",
      "final": [
        "done"
      ],
      "data": "chk",
      "openData": "chk",
      "children": [],
      "steps": [
        {
          "name": "go",
          "from": "start",
          "to": "done",
          "needs": [
            {
              "kind": "answer",
              "roles": [
                "lead"
              ],
              "shape": "ans"
            },
            {
              "kind": "check",
              "check": "score.majority",
              "args": {
                "votes": {
                  "$field": "votes"
                }
              }
            }
          ],
          "then": [
            {
              "kind": "emit-message",
              "messageKind": "decision",
              "toRole": "lead",
              "payloadMap": {
                "text": {
                  "$literal": "Majority reached"
                }
              }
            }
          ]
        }
      ]
    }
  },
  "roster": {
    "seating": {},
    "bindings": {
      "lead": {
        "by": "all"
      }
    },
    "caps": {},
    "grants": {}
  },
  "hooks": {
    "send": "score.send"
  }
};

export const scenario = {
  "format": "telar.scenario/1",
  "id": "score/majority",
  "title": "Only a majority closes the case and sends the decision",
  "steps": [
    {
      "input": {
        "kind": "open",
        "protocol": "p",
        "data": {
          "votes": [
            true,
            false
          ]
        },
        "as": "tie"
      }
    },
    {
      "input": {
        "kind": "open",
        "protocol": "p",
        "data": {
          "votes": [
            true,
            false,
            true
          ]
        },
        "as": "majority"
      }
    },
    {
      "input": {
        "kind": "bind-seat",
        "binding": "all",
        "role": "lead",
        "as": "lead"
      }
    },
    {
      "input": {
        "kind": "answer",
        "case": "$tie",
        "seat": "$lead",
        "payload": {
          "text": "close"
        }
      },
      "expect": {
        "result": {
          "ok": false,
          "code": "UNSATISFIED_NEED"
        }
      }
    },
    {
      "input": {
        "kind": "answer",
        "case": "$majority",
        "seat": "$lead",
        "payload": {
          "text": "close"
        }
      },
      "bind": {
        "decision": {
          "kind": "message",
          "case": "$majority",
          "messageKind": "decision"
        }
      },
      "expect": {
        "states": {
          "$majority": "done"
        },
        "trail": {
          "counts": [
            {
              "match": {
                "kind": "message-delivered",
                "message": "$decision"
              },
              "equals": 1
            }
          ]
        }
      }
    }
  ]
};
