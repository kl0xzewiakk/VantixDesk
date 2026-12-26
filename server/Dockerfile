FROM node:24-alpine
WORKDIR /app
RUN npm install --no-save ws@8 && mkdir /data && chown node /data
COPY server/server.js server/server.js
ENV DATA_FILE=/data/devices.json PORT=21900
USER node
VOLUME /data
EXPOSE 21900
CMD ["node", "server/server.js"]
