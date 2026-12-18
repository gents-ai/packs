# Review task ownership before enabling access control

The Swift sample stores tasks without account IDs. An integer row ID identifies a task and says nothing about its owner. Leave the converted app local and private until an operator can establish ownership. The conversion and import commands never approve grants or start replication.

## Try the policy in isolation

Run these commands from the pack directory. The first step requires only Python. Inspect the two synthetic tasks, the proposed grant, the policy and the pinned release checksums.

```sh
python3 -B scripts/governance.py plan > task-policy.json
cat task-policy.json
shasum -a 256 task-policy.json
```

On macOS, use the same offline archive cache as the Swift conversion. Only after reviewing the plan, replace the placeholder with the printed digest.

```sh
python3 -B scripts/governance.py verify /path/to/cache --approve REVIEWED_SHA256
```

Verification compares it to the built-in plan before opening the archive. The digest binds the choice to this fixture. It does not authenticate the reviewer or approve a production rollout.

| Source identity | DefraDB operation | Expected result |
| --- | --- | --- |
| Alice owns task 7 | Create as Alice’s fresh identity | Can read and edit 7, cannot see 8 |
| Bob owns task 8 | Create as Bob’s fresh identity | Can read 8, cannot see 7 |
| Carol has no tasks | Read before any grant | Empty result |
| Alice shares 7 with Carol | Add the document’s reader relationship | Carol sees only 7, her update is denied and the data stays intact |
| Alice withdraws access | Remove that relationship | Carol sees no tasks again |

The verifier opens a disposable local DefraDB store, checks the grant after reopening it, revokes access and checks again after another reopen. The same process holds the three identities throughout. Success prints the reviewed digest and release. The temporary store is removed on exit. This checks document permissions only. Production identity recovery, collection creation permissions and replication require separate tests.

## Apply the review to an application

1. Record each source account, its verified target identity, the evidence linking them and the rows it owns. For a personal database without account IDs, obtain an explicit ownership decision for that installation. Stop on missing, ambiguous or shared accounts. Never silently give the importer ownership.
2. Map each source permission to a resource, operation and scope. Record who may grant and revoke it. Check create, read, update, delete and delegation separately. Reject unmapped permissions. Keep credentials out of the mapping.
3. Rehearse on a disposable copy with the application's own identities and policy. Create each row as its approved owner and retain the source key to document ID mapping. Repeat the checks above for each role, including unauthorized creation, deletion, delegation, revoked sessions and process restart. Confirm failed writes leave content unchanged.
4. Record the mapping and policy digests, build versions, test results, rollback snapshot and named reviewer. Obtain explicit approval for that exact rollout before enabling policy. Revisit approval whenever the mapping or policy changes.
5. Review replication separately. Identify permitted peers and collections, test offline changes and revocation after reconnect, and document how to handle previously copied data. Revocation cannot recall plaintext a peer already received. Leave replication off until separately approved.
