SELECT json_group_array(json_object(
  'source','synthetic-fixture','projectId',p.project,
  'runs',json((SELECT json_group_array(json_object(
    'projectId',project,'runId',id,'baseSha',body->>'baseSha','task',body->>'task',
    'status',body->>'status','version',version,'binding',json(body->'binding'),
    'approval',json(CASE WHEN json_type(body,'$.approval')='object' THEN
      json_object('id',body->>'$.approval.id','expiresAt',body->>'$.approval.expiresAt',
                  'action',body->>'$.approval.action') END)))
    FROM (SELECT * FROM runs WHERE project=p.project ORDER BY id DESC))),
  'events',json((SELECT json_group_array(json_object(
    'sequence',sequence,'projectId',project,'runId',run,'baseSha',sha,
    'version',version,'status',status,'kind',kind,'at',at,'actor',actor,'approvalId',approval))
    FROM (SELECT * FROM audit WHERE project=p.project ORDER BY sequence DESC)))
)) FROM (SELECT DISTINCT project FROM runs ORDER BY project) p
