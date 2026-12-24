// In the scope of the scripts, but not on the global object. The host makes a real agent of what these hold.
const https = {
  Agent: class Agent {
    constructor(options) {
      this.__agentType = '__https_agent__';
      this.options = options || {};
    }
  },
};
const http = {
  Agent: class Agent {
    constructor(options) {
      this.__agentType = '__http_agent__';
      this.options = options || {};
    }
  },
};
