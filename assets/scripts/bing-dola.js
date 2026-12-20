// Define main function (script entry)
function main(config, profileName) {
  // 1. 获取当前订阅里实际存在的所有策略组名称
  const groups = (config['proxy-groups'] || []).map(g => g.name);

  // 2. 智能探测常用策略组（依次寻找包含节点选择、PROXY、手动、自动的组名，兜底取第一个组或 DIRECT）
  const targetGroup = groups.find(name =>
    name.includes('节点选择') ||
    name.includes('PROXY') ||
    name.includes('Proxy') ||
    name.includes('手动选择') ||
    name.includes('自动选择')
  ) || groups[0] || 'DIRECT';

  // 3. 自定义规则（出口目标动态填入 targetGroup）
  const customRules = [
    // Bing 相关强制直连
    "DOMAIN-SUFFIX,bing.com,DIRECT",
    "DOMAIN-SUFFIX,bing.com.cn,DIRECT",
    "DOMAIN-SUFFIX,cn.bing.com,DIRECT",
    // dola.com 走当前策略组代理
    `DOMAIN-SUFFIX,dola.com,${targetGroup}`
  ];

  // 4. 安全注入到规则列表最前面
  if (!config.rules) {
    config.rules = [];
  }
  for (let i = customRules.length - 1; i >= 0; i--) {
    const rule = customRules[i];
    if (!config.rules.includes(rule)) {
      config.rules.unshift(rule);
    }
  }

  return config;
}
