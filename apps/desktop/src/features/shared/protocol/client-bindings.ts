// Generated from crates/protocol. Do not edit. To regenerate:
// cargo test --locked -p overclock-protocol --lib -- --ignored regenerate_bindings
/**
 *  The credential of the client.
 * 
 *  No field states a role. The engine derives the access from the credential that the secret
 *  matches.
 */
export type Authenticate = {
	/**  The secret of the credential. */
	secret: Secret,
	/**
	 *  The grant that the credential belongs to. Absent for the management credential of the local
	 *  user.
	 */
	grant_id?: GrantId,
};

/**  Names the request to cancel. */
export type Cancel = {
	/**  The request to cancel. A request that already ended is not an error. */
	request_id: RequestId,
};

/**  What one peer can do, or what both peers can do after [`negotiate`](Self::negotiate). */
export type Capabilities = {
	/**  The schema version. */
	version: ProtocolVersion,
	/**  The optional parts of the schema. The order has no meaning. */
	features: Feature[],
};

/**  Names one run of the engine. A restarted engine has a new ID. */
export type EngineInstanceId = string & { readonly __brand: "EngineInstanceId" };

/**  The stable codes of a [`RequestError`]. They are separate from the fault codes of a worker. */
export type ErrorCode = 
/**  The client has a major version that the engine cannot read. */
"incompatible_version" | 
/**  The engine does not know the operation. */
"unknown_operation" | 
/**  The request is not valid. */
"invalid_request" | 
/**  The timeout of the request ended first. */
"deadline_exceeded" | 
/**  The client cancelled the request. */
"cancelled" | 
/**  The engine has too much work. `retry_after_ms` tells when to send the request again. */
"overloaded" | 
/**  The credential is not valid, or it does not permit the operation. */
"unauthorized" | 
/**  The engine does not have the object that the request names, or the client has no access to it. */
"not_found" | 
/**  The engine has a defect. */
"internal" | 
/**  A code that this version does not know. */
UnknownCode;

/**  Names an optional part of a schema that both peers must support. */
export type Feature = string & { readonly __brand: "Feature" };

/**  Names a grant, which is the access that the user gave to one agent. It is not a secret. */
export type GrantId = string & { readonly __brand: "GrantId" };

/**  The engine that answered. */
export type HelloResult = {
	/**  This run of the engine. A new ID means that subscriptions and other live state are gone. */
	engine_instance_id: EngineInstanceId,
	/**  What the engine can do. Each peer calculates the common part. */
	capabilities: Capabilities,
};

/**  What a client can ask. The `type` field holds the variant name in snake case. */
export type Operation = 
/**  Opens the connection with the capabilities of the client. It is the first request. */
{
	type: "hello",
} & Capabilities | 
/**  Proves which credential the client has. It is the second request. */
{
	type: "authenticate",
} & Authenticate | 
/**  Starts the updates of one topic. */
{
	type: "subscribe",
} & Subscribe | 
/**  Stops the updates of one subscription. */
{
	type: "unsubscribe",
} & Unsubscribe | 
/**  Stops the work for one request. It never stops a capture. */
{
	type: "cancel",
} & Cancel;

/**  The result of an operation. The `type` field repeats the type of the operation. */
export type OperationResult = 
/**  The identity and the capabilities of the engine. */
{
	type: "hello",
} & HelloResult | 
/**  The engine accepted the credential. */
{ type: "authenticate" } | 
/**  The new subscription. Its first update comes after this response. */
{
	type: "subscribe",
} & SubscribeResult | 
/**  The subscription has ended. */
{ type: "unsubscribe" } | 
/**  The engine accepted the cancellation. The cancelled request still gets its own response. */
{ type: "cancel" };

/**  A response has a `result` field or an `error` field, and never both. */
export type Outcome = 
/**  The operation succeeded. */
({ result: OperationResult }) & { error?: never } | 
/**  The operation failed. */
({ error: RequestError }) & { result?: never };

/**  The version of one schema. */
export type ProtocolVersion = {
	/**  Changes when an older peer cannot read the messages. Peers need the same major version. */
	major: number,
	/**  Changes when the schema gets optional parts that an older peer can ignore. */
	minor: number,
};

/**  A position in the UI, in microseconds from the start of the time axis. */
export type RelativeMicros = number;

/**  A message from a client to the engine. */
export type RequestEnvelope = {
	/**  The ID of this request. The client selects a new one for each request. */
	request_id: RequestId,
	/**  The time that the engine has to answer. */
	timeout_ms: TimeoutMillis,
	/**  The operation. */
	operation: Operation,
};

/**  The reason that a request failed. */
export type RequestError = {
	/**  The stable code. Programs use this field only. */
	code: ErrorCode,
	/**  Text for a person, without private data from the target. */
	message: string,
	/**  The time to wait before a retry. Absent when the engine has no estimate. */
	retry_after_ms?: RetryAfterMillis,
};

/**  Names a request. The sender selects it and the reply repeats it. */
export type RequestId = string & { readonly __brand: "RequestId" };

/**  The answer of the engine to one request. */
export type ResponseEnvelope = {
	/**  The request that this response answers. */
	request_id: RequestId,
} & Outcome;

/**  The time in milliseconds to wait before a retry. The maximum is ten minutes. */
export type RetryAfterMillis = number;

/**  The secret of a credential: 32 random bytes as 64 lowercase hexadecimal characters. */
export type Secret = string & { readonly __brand: "Secret" };

/**  The position of a message in one direction of a connection. The first message has 1. */
export type Sequence = number;

/**  Names the state to watch. */
export type Subscribe = {
	/**  The kind of state. */
	topic: TopicName,
	/**  The workspace that the state belongs to. */
	workspace_id: WorkspaceId,
	/**  The selected target. Absent for a topic about the complete workspace. */
	target_id?: TargetId,
};

/**  The subscription that the engine started. */
export type SubscribeResult = {
	/**  The ID in each update of the subscription. */
	subscription_id: SubscriptionId,
};

/**  Names a subscription of one connection. */
export type SubscriptionId = string & { readonly __brand: "SubscriptionId" };

/**  Names a process that the engine selected. It is never a process ID. */
export type TargetId = string & { readonly __brand: "TargetId" };

/**
 *  The time in milliseconds that a receiver has to answer, from the moment it has the frame.
 * 
 *  It is relative because the clocks of two processes can differ. The maximum is ten minutes.
 */
export type TimeoutMillis = number;

/**  Names the kind of state that a client can subscribe to. */
export type TopicName = string & { readonly __brand: "TopicName" };

/**  A code from a peer with a newer minor version. */
export type UnknownCode = string & { readonly __brand: "UnknownCode" };

/**  Names the subscription to stop. */
export type Unsubscribe = {
	/**  The subscription to stop. An unknown one, or one that already ended, is not an error. */
	subscription_id: SubscriptionId,
};

/**  A change of the state that a client subscribed to. */
export type Update<S, D> = 
/**  The full state. It replaces the state that the client has. */
{ type: "snapshot"; 
/**  The state. */
state: S } | 
/**  The changes since the previous update. */
{ type: "delta"; 
/**  The changes. */
changes: D } | 
/**
 *  The engine cannot send every update, for example because the client is slow. This is the last
 *  update of the subscription. To continue, the client subscribes again and gets a new snapshot.
 */
{ type: "gap" };

/**  A message from the engine about one subscription. `S` is a full state and `D` is a change of it. */
export type UpdateEnvelope<S, D> = {
	/**  The subscription that the update belongs to. */
	subscription_id: SubscriptionId,
	/**  The position of this update in the subscription. */
	sequence: Sequence,
	/**  The update. */
	update: Update<S, D>,
};

/**  Names a workspace that the user created. */
export type WorkspaceId = string & { readonly __brand: "WorkspaceId" };
